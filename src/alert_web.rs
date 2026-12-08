use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tower_http::set_header::SetResponseHeaderLayer;

use crate::alerts::{AlertStore, RuleInput, WebhookClient, name, webhook_url};

const SESSION_COOKIE: &str = "pulse_alert_admin";
const SESSION_SECONDS: u64 = 8 * 60 * 60;

#[derive(Clone, Default)]
pub struct AdminAuth(AccessMode);

#[derive(Clone, Default)]
enum AccessMode {
    #[default]
    ReadOnly,
    SelfUse,
    Administrator(Arc<Administrator>),
}

struct Administrator {
    username: [u8; 32],
    password: [u8; 32],
    state: Mutex<AuthState>,
}

#[derive(Default)]
struct AuthState {
    sessions: HashMap<String, Instant>,
    retry_after: Option<Instant>,
}

impl AdminAuth {
    pub fn from_env() -> Result<Self> {
        fn setting(key: &str) -> Result<Option<String>> {
            match std::env::var(key) {
                Ok(value) => Ok(Some(value)),
                Err(std::env::VarError::NotPresent) => Ok(None),
                Err(error) => Err(error).with_context(|| format!("无法读取 {key}")),
            }
        }
        let self_use = setting("PULSE_ALERTS__SELF_USE")?
            .map(|value| value.parse::<bool>())
            .transpose()
            .context("PULSE_ALERTS__SELF_USE 必须为 true 或 false")?
            .unwrap_or(false);
        if self_use {
            return Ok(Self(AccessMode::SelfUse));
        }

        match (
            setting("PULSE_ALERTS__ADMIN_USERNAME")?,
            setting("PULSE_ALERTS__ADMIN_PASSWORD")?,
        ) {
            (None, None) => Ok(Self::default()),
            (Some(username), Some(password)) => Self::new(&username, &password),
            _ => bail!("请同时设置 PULSE_ALERTS__ADMIN_USERNAME 和 PULSE_ALERTS__ADMIN_PASSWORD"),
        }
    }

    fn new(username: &str, password: &str) -> Result<Self> {
        if username.trim().is_empty() || password.is_empty() {
            bail!("管理员用户名和密码不能为空");
        }
        Ok(Self(AccessMode::Administrator(Arc::new(Administrator {
            username: hash(username),
            password: hash(password),
            state: Mutex::default(),
        }))))
    }

    fn administrator(&self) -> Option<&Administrator> {
        match &self.0 {
            AccessMode::Administrator(administrator) => Some(administrator),
            _ => None,
        }
    }

    fn self_use(&self) -> bool {
        matches!(self.0, AccessMode::SelfUse)
    }

    fn can_edit(&self, headers: &HeaderMap) -> bool {
        if self.self_use() {
            return true;
        }
        session_cookie(headers)
            .zip(self.administrator())
            .is_some_and(|(token, administrator)| {
                administrator
                    .state
                    .lock()
                    .expect("管理员会话锁")
                    .sessions
                    .get(token)
                    .is_some_and(|expires| *expires > Instant::now())
            })
    }

    fn require(&self, headers: &HeaderMap) -> Result<(), AlertError> {
        require_same_origin(headers)?;
        if !self.can_edit(headers) {
            return Err(AlertError(
                StatusCode::UNAUTHORIZED,
                "请先登录 Pulse 管理员账号".into(),
            ));
        }
        Ok(())
    }
}

fn hash(value: &str) -> [u8; 32] {
    Sha256::digest(value.as_bytes()).into()
}

fn session_cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|header| header.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|cookie| cookie.trim().split_once('='))
        .find_map(|(name, token)| (name == SESSION_COOKIE).then_some(token))
}

fn cookie_header(headers: &HeaderMap, token: &str, age: u64) -> (header::HeaderName, String) {
    let secure = headers
        .get("x-forwarded-proto")
        .is_some_and(|proto| proto == "https")
        || headers
            .get(header::ORIGIN)
            .and_then(|origin| origin.to_str().ok())
            .is_some_and(|origin| origin.starts_with("https://"));
    let mut cookie =
        format!("{SESSION_COOKIE}={token}; Path=/; Max-Age={age}; HttpOnly; SameSite=Strict");
    if secure {
        cookie.push_str("; Secure");
    }
    (header::SET_COOKIE, cookie)
}

fn require_same_origin(headers: &HeaderMap) -> Result<(), AlertError> {
    if headers
        .get("sec-fetch-site")
        .is_some_and(|site| site != "same-origin" && site != "none")
    {
        return Err(AlertError(
            StatusCode::FORBIDDEN,
            "请从 Pulse 控制台发起此操作".into(),
        ));
    }
    Ok(())
}

#[derive(Clone)]
struct AlertWeb {
    store: AlertStore,
    auth: AdminAuth,
    client: WebhookClient,
}

pub(crate) fn routes(store: AlertStore, auth: AdminAuth, client: WebhookClient) -> Router {
    Router::new()
        .route("/api/v1/alerts", get(list))
        .route("/api/v1/alerts/admin", post(login))
        .route("/api/v1/alerts/admin/logout", post(logout))
        .route("/api/v1/alerts/channels", post(create_channel))
        .route("/api/v1/alerts/channels/{id}", put(update_channel))
        .route("/api/v1/alerts/channels/test", post(test_channel))
        .route("/api/v1/alerts/rules", post(create_rule))
        .route("/api/v1/alerts/rules/{id}", put(update_rule))
        .with_state(AlertWeb {
            store,
            auth,
            client,
        })
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        ))
}

#[derive(Debug)]
struct AlertError(StatusCode, String);

impl AlertError {
    fn bad_request(message: &str) -> Self {
        Self(StatusCode::BAD_REQUEST, message.into())
    }

    fn not_found(message: &str) -> Self {
        Self(StatusCode::NOT_FOUND, message.into())
    }
}

impl From<sqlx::Error> for AlertError {
    fn from(error: sqlx::Error) -> Self {
        if error
            .as_database_error()
            .is_some_and(|error| error.is_foreign_key_violation())
        {
            return Self::bad_request("请选择存在的通知渠道");
        }
        tracing::error!(%error, "告警配置操作失败");
        Self(
            StatusCode::INTERNAL_SERVER_ERROR,
            "告警配置暂时不可用".into(),
        )
    }
}

impl IntoResponse for AlertError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "message": self.1 }))).into_response()
    }
}

async fn list(State(web): State<AlertWeb>, headers: HeaderMap) -> Result<Json<Value>, AlertError> {
    let (rules, channels) = tokio::try_join!(web.store.rules(), web.store.channels())?;
    Ok(Json(json!({
        "admin_configured": web.auth.administrator().is_some(),
        "self_use": web.auth.self_use(),
        "can_edit": web.auth.can_edit(&headers),
        "rules": rules,
        "channels": channels,
    })))
}

#[derive(Deserialize)]
struct Login {
    username: String,
    password: String,
}

async fn login(
    State(web): State<AlertWeb>,
    headers: HeaderMap,
    Json(input): Json<Login>,
) -> Result<impl IntoResponse, AlertError> {
    require_same_origin(&headers)?;
    let administrator = web.auth.administrator().ok_or_else(|| {
        AlertError(
            StatusCode::SERVICE_UNAVAILABLE,
            "部署时尚未配置 Pulse 管理员账号".into(),
        )
    })?;
    let now = Instant::now();
    let mut state = administrator.state.lock().expect("管理员会话锁");
    if state
        .retry_after
        .is_some_and(|retry_after| now < retry_after)
    {
        return Err(AlertError(
            StatusCode::TOO_MANY_REQUESTS,
            "登录尝试过于频繁，请稍后再试".into(),
        ));
    }
    let valid = administrator.username.ct_eq(&hash(&input.username))
        & administrator.password.ct_eq(&hash(&input.password));
    if !bool::from(valid) {
        state.retry_after = Some(now + Duration::from_secs(1));
        return Err(AlertError(
            StatusCode::UNAUTHORIZED,
            "管理员用户名或密码错误".into(),
        ));
    }

    let mut random = [0; 32];
    getrandom::fill(&mut random).map_err(|_| {
        AlertError(
            StatusCode::INTERNAL_SERVER_ERROR,
            "暂时无法创建登录会话".into(),
        )
    })?;
    let token = hex::encode(random);
    state.sessions.retain(|_, expires| *expires > now);
    if let Some(key) = session_cookie(&headers) {
        state.sessions.remove(key);
    }
    if state.sessions.len() >= 64
        && let Some(oldest) = state
            .sessions
            .iter()
            .min_by_key(|(_, expires)| **expires)
            .map(|(token, _)| token.clone())
    {
        state.sessions.remove(&oldest);
    }
    state
        .sessions
        .insert(token.clone(), now + Duration::from_secs(SESSION_SECONDS));
    Ok((
        [cookie_header(&headers, &token, SESSION_SECONDS)],
        Json(json!({ "can_edit": true })),
    ))
}

async fn logout(
    State(web): State<AlertWeb>,
    headers: HeaderMap,
    Json(_): Json<Value>,
) -> Result<impl IntoResponse, AlertError> {
    require_same_origin(&headers)?;
    if let Some((token, administrator)) = session_cookie(&headers).zip(web.auth.administrator()) {
        administrator
            .state
            .lock()
            .expect("管理员会话锁")
            .sessions
            .remove(token);
    }
    Ok((
        [cookie_header(&headers, "", 0)],
        Json(json!({ "can_edit": web.auth.can_edit(&headers) })),
    ))
}

#[derive(Deserialize)]
struct ChannelInput {
    name: String,
    webhook: Option<String>,
    enabled: bool,
}

async fn create_channel(
    State(web): State<AlertWeb>,
    headers: HeaderMap,
    Json(input): Json<ChannelInput>,
) -> Result<impl IntoResponse, AlertError> {
    web.auth.require(&headers)?;
    let name = name(&input.name).map_err(AlertError::bad_request)?;
    let webhook = webhook_url(input.webhook.as_deref().unwrap_or_default())
        .map_err(AlertError::bad_request)?;
    let id = web
        .store
        .create_channel(name, webhook.as_str(), input.enabled)
        .await?;
    Ok((StatusCode::CREATED, Json(json!({ "id": id }))))
}

async fn update_channel(
    State(web): State<AlertWeb>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(input): Json<ChannelInput>,
) -> Result<Json<Value>, AlertError> {
    web.auth.require(&headers)?;
    let name = name(&input.name).map_err(AlertError::bad_request)?;
    let webhook = input
        .webhook
        .as_deref()
        .map(webhook_url)
        .transpose()
        .map_err(AlertError::bad_request)?;
    if !web
        .store
        .update_channel(
            id,
            name,
            webhook.as_ref().map(reqwest::Url::as_str),
            input.enabled,
        )
        .await?
    {
        return Err(AlertError::not_found("通知渠道不存在"));
    }
    Ok(Json(json!({ "id": id })))
}

#[derive(Deserialize)]
struct TestInput {
    id: Option<i64>,
    webhook: Option<String>,
}

async fn test_channel(
    State(web): State<AlertWeb>,
    headers: HeaderMap,
    Json(input): Json<TestInput>,
) -> Result<Json<Value>, AlertError> {
    web.auth.require(&headers)?;
    let webhook = match (input.webhook, input.id) {
        (Some(webhook), _) => webhook,
        (None, Some(id)) => web
            .store
            .saved_webhook(id)
            .await?
            .ok_or_else(|| AlertError::not_found("通知渠道不存在"))?,
        (None, None) => return Err(AlertError::bad_request("请先填写 Webhook 地址")),
    };
    let url = webhook_url(&webhook).map_err(AlertError::bad_request)?;
    web.client
        .send(
            url.as_str(),
            "【Pulse 测试通知】企业微信渠道已收到测试消息。",
        )
        .await
        .map_err(|error| AlertError(StatusCode::BAD_GATEWAY, error.to_string()))?;
    Ok(Json(
        json!({ "message": "测试消息已发送，请查看企业微信群" }),
    ))
}

async fn create_rule(
    State(web): State<AlertWeb>,
    headers: HeaderMap,
    Json(mut input): Json<RuleInput>,
) -> Result<impl IntoResponse, AlertError> {
    web.auth.require(&headers)?;
    input.validate().map_err(AlertError::bad_request)?;
    let id = web.store.create_rule(&input).await?;
    Ok((StatusCode::CREATED, Json(json!({ "id": id }))))
}

async fn update_rule(
    State(web): State<AlertWeb>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(mut input): Json<RuleInput>,
) -> Result<Json<Value>, AlertError> {
    web.auth.require(&headers)?;
    input.validate().map_err(AlertError::bad_request)?;
    if !web.store.update_rule(id, &input).await? {
        return Err(AlertError::not_found("告警规则不存在"));
    }
    Ok(Json(json!({ "id": id })))
}

#[cfg(test)]
mod tests {
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use tower::ServiceExt;

    use super::*;
    use crate::db::Database;

    #[tokio::test]
    async fn self_use_allows_manage_without_a_session_and_keeps_origin_checks() {
        let db = Database::connect_memory().await.unwrap();
        let app = routes(
            db.alert_store(),
            AdminAuth(AccessMode::SelfUse),
            WebhookClient::new().unwrap(),
        );
        let request = |method: &str, path: &str, body: Value| {
            Request::builder()
                .method(method)
                .uri(format!("/api/v1/alerts{path}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap()
        };
        let response = app
            .clone()
            .oneshot(request("GET", "", Value::Null))
            .await
            .unwrap();
        let state: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(state["self_use"], true);
        assert_eq!(state["can_edit"], true);
        assert_eq!(state["admin_configured"], false);

        let channel = json!({
            "name": "自用渠道",
            "enabled": false,
            "webhook": "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=test"
        });
        let mut cross_site = request("POST", "/channels", channel.clone());
        cross_site
            .headers_mut()
            .insert("sec-fetch-site", HeaderValue::from_static("cross-site"));
        let response = app.clone().oneshot(cross_site).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);

        let response = app
            .clone()
            .oneshot(request("POST", "/channels", channel))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);

        let rule = json!({ "name": "OOM", "kind": "oom", "channel_id": 1, "enabled": false });
        let response = app
            .clone()
            .oneshot(request("POST", "/rules", rule))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);

        let response = app
            .oneshot(request("POST", "/channels/test", json!({ "webhook": "" })))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn default_access_remains_read_only() {
        let auth = AdminAuth::default();
        assert!(!auth.self_use());
        assert!(!auth.can_edit(&HeaderMap::new()));
    }

    #[tokio::test]
    async fn only_an_authenticated_admin_can_write_or_test_channels() {
        let db = Database::connect_memory().await.unwrap();
        let app = routes(
            db.alert_store(),
            AdminAuth::new("admin", "test-password").unwrap(),
            WebhookClient::new().unwrap(),
        );
        let key = "test-robot-secret";
        let channel = json!({
            "name": "值班群",
            "webhook": format!("https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key={key}"),
            "enabled": true
        });
        let request = |method: &str, path: &str, value: &Value, cookie: &str| {
            Request::builder()
                .method(method)
                .uri(format!("/api/v1/alerts{path}"))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, cookie)
                .body(Body::from(value.to_string()))
                .unwrap()
        };
        for path in ["/channels", "/channels/test"] {
            let response = app
                .clone()
                .oneshot(request("POST", path, &channel, ""))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }

        let credentials = json!({ "username": "admin", "password": "test-password" });
        let response = app
            .clone()
            .oneshot(request("POST", "/admin", &credentials, ""))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let cookie = response.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        let mut cross_site = request("POST", "/channels", &channel, cookie);
        cross_site
            .headers_mut()
            .insert("sec-fetch-site", HeaderValue::from_static("cross-site"));
        let response = app.clone().oneshot(cross_site).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);

        let response = app
            .clone()
            .oneshot(request("POST", "/channels", &channel, cookie))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let rule = json!({
            "name": "CPU 高", "kind": "host_cpu", "threshold": 90.0,
            "duration_seconds": 300, "channel_id": 1, "enabled": true
        });
        let response = app
            .clone()
            .oneshot(request("POST", "/rules", &rule, cookie))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let response = app
            .clone()
            .oneshot(request("GET", "", &json!(null), ""))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let decoded: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(decoded["rules"][0]["kind"], "host_cpu");
        assert_eq!(decoded["can_edit"], false);
        assert!(!String::from_utf8_lossy(&body).contains(key));

        let response = app
            .clone()
            .oneshot(request("POST", "/admin/logout", &json!({}), cookie))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let response = app
            .oneshot(request("POST", "/channels", &channel, cookie))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
}

//! The renderer never receives account tokens or chooses an arbitrary network URL.
use reqwest::{Client, Method, StatusCode};
use serde_json::{Value, json};
use std::{
    sync::{Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant},
};
use tokio::sync::watch;

type RefreshOutcome = Option<Result<String, String>>;

pub struct MiniCloud(Mutex<MiniCloudState>);

struct MiniCloudState {
    session: Option<Session>,
    next_generation: u64,
    login_in_flight: bool,
    refresh_in_flight: Option<(
        u64,
        watch::Sender<RefreshOutcome>,
        watch::Receiver<RefreshOutcome>,
    )>,
}

impl Default for MiniCloud {
    fn default() -> Self {
        Self(Mutex::new(MiniCloudState {
            session: None,
            next_generation: 1,
            login_in_flight: false,
            refresh_in_flight: None,
        }))
    }
}

impl MiniCloud {
    fn lock_state(&self) -> MutexGuard<'_, MiniCloudState> {
        self.0.lock().unwrap_or_else(|poison| poison.into_inner())
    }
}

/// RAII 登录并发守卫：即便登录 Future 被取消或异常中止，也会在 Drop 时同步释放 `login_in_flight`。
struct LoginGuard<'a> {
    state: &'a MiniCloud,
    active: bool,
}

impl Drop for LoginGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            self.state.lock_state().login_in_flight = false;
        }
    }
}

/// RAII 刷新并发守卫：确保单飞 leader 在完成、取消或 panic 时均清理 `refresh_in_flight` 并唤醒所有等待者。
struct RefreshGuard<'a> {
    state: &'a MiniCloud,
    generation: u64,
    tx: Option<watch::Sender<RefreshOutcome>>,
}

impl<'a> RefreshGuard<'a> {
    fn finish(mut self, outcome: &Result<String, String>) {
        if let Some(tx) = self.tx.take() {
            let mut guard = self.state.lock_state();
            if guard
                .refresh_in_flight
                .as_ref()
                .is_some_and(|(in_flight_gen, _, _)| *in_flight_gen == self.generation)
            {
                guard.refresh_in_flight = None;
            }
            drop(guard);
            let _ = tx.send(Some(outcome.clone()));
        }
    }
}

impl Drop for RefreshGuard<'_> {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let mut guard = self.state.lock_state();
            if guard
                .refresh_in_flight
                .as_ref()
                .is_some_and(|(in_flight_gen, _, _)| *in_flight_gen == self.generation)
            {
                guard.refresh_in_flight = None;
            }
            drop(guard);
            let _ = tx.send(Some(Err("登录刷新已中断，请稍后重试".into())));
        }
    }
}

struct Session {
    generation: u64,
    access: String,
    refresh: String,
    expires: Instant,
}

struct HttpError {
    status: Option<StatusCode>,
    message: String,
}
fn base() -> String {
    // Loopback override is only compiled into debug builds for isolated integration tests.
    #[cfg(debug_assertions)]
    if let Ok(value) = std::env::var("TK_MINI_API_BASE")
        && let Ok(url) = reqwest::Url::parse(&value)
        && url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
    {
        return value.trim_end_matches('/').to_owned();
    }
    "https://api.tktiku.cn/api/v1".into()
}
fn client() -> Result<&'static Client, String> {
    static HTTP_CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();
    HTTP_CLIENT
        .get_or_init(|| {
            Client::builder()
                .timeout(Duration::from_secs(20))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|_| "无法创建安全连接".into())
        })
        .as_ref()
        .map_err(Clone::clone)
}
async fn request_at(
    api_base: &str,
    method: Method,
    path: &str,
    body: Value,
    token: Option<&str>,
) -> Result<Value, String> {
    request_at_detailed(api_base, method, path, body, token)
        .await
        .map_err(|error| error.message)
}

async fn request_at_detailed(
    api_base: &str,
    method: Method,
    path: &str,
    body: Value,
    token: Option<&str>,
) -> Result<Value, HttpError> {
    let client = client().map_err(|message| HttpError {
        status: None,
        message,
    })?;
    let mut request = client.request(method.clone(), format!("{api_base}{path}"));
    if method != Method::GET {
        request = request.json(&body);
    }
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let mut response = request.send().await.map_err(|_| HttpError {
        status: None,
        message: "网络连接失败，操作结果尚未确认，请刷新后重试".to_owned(),
    })?;
    let status = response.status();
    let retry_after = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(60)
        .clamp(1, 120);
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| HttpError {
        status: Some(status),
        message: "响应中断，请刷新确认操作结果".to_owned(),
    })? {
        if bytes.len() + chunk.len() > 10 * 1024 * 1024 {
            return Err(HttpError {
                status: Some(status),
                message: "服务器响应过大".into(),
            });
        }
        bytes.extend_from_slice(&chunk);
    }
    let data: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if status == StatusCode::TOO_MANY_REQUESTS {
        return Err(HttpError {
            status: Some(status),
            message: format!(
                "TK_MINI_HTTP_ERROR:{}",
                json!({
                    "status": 429, "code": "RATE_LIMITED", "retryAfterSeconds": retry_after,
                    "message": "操作过于频繁，请稍后重试",
                })
            ),
        });
    }
    if status == StatusCode::UNAUTHORIZED {
        return Err(HttpError {
            status: Some(status),
            message: "登录已过期，请重新登录小程序管理账号".into(),
        });
    }
    if status == StatusCode::NOT_FOUND && path == "/mini-owner/management/state" {
        return Err(HttpError {
            status: Some(status),
            message: "MINI_PAGED_MANAGEMENT_UNAVAILABLE: 云服务尚未支持分页管理".into(),
        });
    }
    if !status.is_success() {
        return Err(HttpError {
            status: Some(status),
            message: data
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("小程序服务暂不可用，请稍后刷新重试")
                .chars()
                .take(300)
                .collect(),
        });
    }
    if status == StatusCode::NO_CONTENT {
        return Ok(Value::Null);
    }
    if data.is_null() {
        return Err(HttpError {
            status: Some(status),
            message: "服务器响应格式无效".into(),
        });
    }
    Ok(data)
}

fn session(data: &Value, generation: u64) -> Result<Session, String> {
    let access = data["access_token"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("登录响应无效")?;
    let refresh = data["refresh_token"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("登录响应无效")?;
    let seconds = data["access_expires_in"]
        .as_u64()
        .unwrap_or(900)
        .clamp(1, 86400);
    Ok(Session {
        generation,
        access: access.into(),
        refresh: refresh.into(),
        expires: Instant::now() + Duration::from_secs(seconds.saturating_sub(30)),
    })
}

async fn login_at(
    state: &MiniCloud,
    api_base: &str,
    account: String,
    password: String,
    register: bool,
) -> Result<Value, String> {
    let mut login_guard = {
        let mut guard = state.lock_state();
        if guard.session.is_some() {
            return Err("请先退出当前小程序管理账号".into());
        }
        if guard.login_in_flight {
            return Err("正在登录中，请稍候".into());
        }
        guard.login_in_flight = true;
        LoginGuard {
            state,
            active: true,
        }
    };
    let (path, body) = if register {
        (
            "/auth/register",
            json!({"username":account,"password":password,"device_name":"TK桌面小程序管理"}),
        )
    } else {
        (
            "/auth/login",
            json!({"account":account,"password":password,"device_name":"TK桌面小程序管理"}),
        )
    };
    let result = request_at(api_base, Method::POST, path, body, None).await;
    let mut guard = state.lock_state();
    guard.login_in_flight = false;
    login_guard.active = false;
    let data = result?;
    if guard.session.is_some() {
        return Err("请先退出当前小程序管理账号".into());
    }
    let generation = guard.next_generation;
    guard.next_generation = guard.next_generation.saturating_add(1);
    guard.session = Some(session(&data, generation)?);
    Ok(data["user"].clone())
}

#[tauri::command]
pub async fn mini_cloud_login(
    state: tauri::State<'_, MiniCloud>,
    account: String,
    password: String,
    register: bool,
) -> Result<Value, String> {
    login_at(&state, &base(), account, password, register).await
}
fn allowed(method: &str, path: &str) -> bool {
    match (method, path) {
        ("GET", "/mini-owner/state")
        | ("GET", "/mini-owner/support-contact")
        | ("GET", "/mini-owner/state?activePublications=true")
        | ("GET", "/mini-owner/management/state")
        | ("GET", "/mini-owner/management/state?omitPublications=true")
        | ("POST", "/mini-owner/learning")
        | ("POST", "/mini-owner/members/search")
        | ("POST", "/mini-owner/invites/search")
        | ("POST", "/mini-owner/publications/search")
        | ("PUT", "/mini-owner/bank")
        | ("POST", "/mini-owner/invites")
        | ("POST", "/mini-owner/assets/check")
        | ("POST", "/mini-owner/assets") => true,
        _ => {
            let parts: Vec<_> = path.split('/').collect();
            if parts.len() == 5
                && parts[0].is_empty()
                && parts[1] == "mini-owner"
                && parts[2] == "invites"
                && parts[4] == "rotate"
                && uuid::Uuid::parse_str(parts[3]).is_ok()
            {
                return method == "POST";
            }
            if parts.len() != 4
                || !parts[0].is_empty()
                || parts[1] != "mini-owner"
                || uuid::Uuid::parse_str(parts[3]).is_err()
            {
                return false;
            }
            matches!(
                (method, parts[2]),
                ("DELETE", "invites")
                    | ("PUT", "feedback")
                    | ("PUT" | "DELETE", "members" | "publications")
            )
        }
    }
}
#[tauri::command]
pub async fn mini_cloud_request(
    state: tauri::State<'_, MiniCloud>,
    method: String,
    path: String,
    body: Value,
) -> Result<Value, String> {
    owner_request(&state, &base(), &method, &path, body).await
}

/// 单飞刷新同代际会话：
/// - 绝不跨锁执行 HTTP 请求，避免阻塞登出或并行请求；
/// - 校验会话代际一致，防止登出或切换账号后跨账号重放旧请求；
/// - 仅在服务端明确返回 401/403 拒绝刷新令牌时清除会话，网络抖动/5xx/429 保留当前会话；
/// - 并发等待者直接复用本轮 leader 广播的结果（含瞬时失败），避免失败后触发重试风暴，
///   且通过 `RefreshGuard` 的 `Drop` 确保取消/panic 时自动清理 `refresh_in_flight`。
async fn refresh_session_single_flight(
    state: &MiniCloud,
    api_base: &str,
    expected_generation: u64,
    stale_access: &str,
) -> Result<String, String> {
    enum RefreshAction<'a> {
        Cached(String),
        Wait(watch::Receiver<RefreshOutcome>),
        Lead(String, RefreshGuard<'a>),
    }

    let action = {
        let mut guard = state.lock_state();
        let Some(credentials) = guard.session.as_ref() else {
            return Err("登录已过期，请重新登录小程序管理账号".into());
        };
        if credentials.generation != expected_generation {
            return Err("登录已过期，请重新登录小程序管理账号".into());
        }
        if credentials.access != stale_access && Instant::now() < credentials.expires {
            RefreshAction::Cached(credentials.access.clone())
        } else if let Some((in_flight_gen, _, rx)) = guard.refresh_in_flight.as_ref()
            && *in_flight_gen == expected_generation
        {
            RefreshAction::Wait(rx.clone())
        } else {
            let refresh_token = credentials.refresh.clone();
            let (tx, rx) = watch::channel(None);
            guard.refresh_in_flight = Some((expected_generation, tx.clone(), rx));
            RefreshAction::Lead(
                refresh_token,
                RefreshGuard {
                    state,
                    generation: expected_generation,
                    tx: Some(tx),
                },
            )
        }
    };

    let (refresh_token, refresh_guard) = match action {
        RefreshAction::Cached(access) => return Ok(access),
        RefreshAction::Wait(mut rx) => loop {
            if let Some(outcome) = rx.borrow().clone() {
                return outcome;
            }
            if rx.changed().await.is_err() {
                return Err("登录刷新已中断，请稍后重试".into());
            }
        },
        RefreshAction::Lead(token, guard) => (token, guard),
    };

    let result = request_at_detailed(
        api_base,
        Method::POST,
        "/auth/refresh",
        json!({"refresh_token": refresh_token}),
        None,
    )
    .await;

    let outcome = {
        let mut guard = state.lock_state();
        match result {
            Ok(data) => match session(&data, expected_generation) {
                Ok(next) => {
                    if guard
                        .session
                        .as_ref()
                        .is_some_and(|s| s.generation == expected_generation)
                    {
                        let next_access = next.access.clone();
                        guard.session = Some(next);
                        Ok(next_access)
                    } else {
                        Err("登录已过期，请重新登录小程序管理账号".into())
                    }
                }
                Err(error) => Err(error),
            },
            Err(error) => {
                if matches!(
                    error.status,
                    Some(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
                ) && guard
                    .session
                    .as_ref()
                    .is_some_and(|s| s.generation == expected_generation)
                {
                    guard.session = None;
                }
                Err(error.message)
            }
        }
    };
    refresh_guard.finish(&outcome);
    outcome
}

// The URL is chosen only by native code, never by a renderer IPC argument.
// Keeping this operation separate lets contract tests exercise authentication,
// route validation and real HTTP transport without launching a desktop window.
async fn owner_request(
    state: &MiniCloud,
    api_base: &str,
    method: &str,
    path: &str,
    body: Value,
) -> Result<Value, String> {
    if !allowed(method, path) {
        return Err("不支持的小程序管理操作".into());
    }
    if body.to_string().len() > 8 * 1024 * 1024 {
        return Err("试卷内容超过 8 MB，请拆分后发布".into());
    }
    // Only this fixed, read-only route is public, including before account login.
    if method == "GET" && path == "/mini-owner/support-contact" {
        return request_at(api_base, Method::GET, path, json!({}), None).await;
    }
    let method_parsed = Method::from_bytes(method.as_bytes()).map_err(|_| "请求方法无效")?;
    let (generation, mut access, needs_refresh) = {
        let guard = state.lock_state();
        let credentials = guard.session.as_ref().ok_or("请先登录小程序管理账号")?;
        (
            credentials.generation,
            credentials.access.clone(),
            Instant::now() >= credentials.expires,
        )
    };
    if needs_refresh {
        access = refresh_session_single_flight(state, api_base, generation, &access).await?;
    }
    let first = request_at_detailed(
        api_base,
        method_parsed.clone(),
        path,
        body.clone(),
        Some(&access),
    )
    .await;
    match first {
        Ok(data) => Ok(data),
        Err(error) if error.status == Some(StatusCode::UNAUTHORIZED) => {
            access = refresh_session_single_flight(state, api_base, generation, &access).await?;
            let retry =
                request_at_detailed(api_base, method_parsed, path, body, Some(&access)).await;
            match retry {
                Ok(data) => Ok(data),
                Err(retry_error) => {
                    if retry_error.status == Some(StatusCode::UNAUTHORIZED) {
                        let mut guard = state.lock_state();
                        if guard
                            .session
                            .as_ref()
                            .is_some_and(|s| s.generation == generation && s.access == access)
                        {
                            guard.session = None;
                        }
                    }
                    Err(retry_error.message)
                }
            }
        }
        Err(error) => Err(error.message),
    }
}

async fn logout_at(state: &MiniCloud, api_base: &str) -> Result<(), String> {
    let (taken, pending_tx) = {
        let mut guard = state.lock_state();
        let taken = guard.session.take();
        let tx = guard.refresh_in_flight.take().map(|(_, tx, _)| tx);
        (taken, tx)
    };
    if let Some(tx) = pending_tx {
        let _ = tx.send(Some(Err("登录已过期，请重新登录小程序管理账号".into())));
    }
    if let Some(credentials) = taken {
        request_at(
            api_base,
            Method::POST,
            "/auth/logout",
            json!({"refresh_token":credentials.refresh}),
            Some(&credentials.access),
        )
        .await?;
    }
    Ok(())
}

#[tauri::command]
pub async fn mini_cloud_logout(state: tauri::State<'_, MiniCloud>) -> Result<(), String> {
    logout_at(&state, &base()).await
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    #[test]
    fn bridge_allows_only_owner_routes_and_never_admin_or_arbitrary_urls() {
        let id = "00000000-0000-4000-8000-000000000001";
        assert!(allowed("PUT", &format!("/mini-owner/publications/{id}")));
        assert!(allowed("DELETE", &format!("/mini-owner/members/{id}")));
        for path in [
            "/mini-owner/members/not-a-uuid".to_owned(),
            format!("/mini-owner/members/{id}/extra"),
            format!("/mini-owner/members/{id}?owner=other"),
            "/mini-owner/members/../state".to_owned(),
        ] {
            assert!(!allowed("DELETE", &path));
        }
        assert!(!allowed("POST", &format!("/mini-owner/members/{id}")));
        assert!(allowed("GET", "/mini-owner/state"));
        assert!(allowed("GET", "/mini-owner/support-contact"));
        assert!(allowed("PUT", &format!("/mini-owner/feedback/{id}")));
        assert!(!allowed("PUT", "/mini-owner/feedback/not-a-uuid"));
        assert!(!allowed("GET", &format!("/mini-owner/feedback/{id}")));
        assert!(!allowed(
            "PUT",
            &format!("/mini-owner/feedback/{id}?owner=other")
        ));
        assert!(!allowed("PUT", "/mini-owner/support-contact"));
        assert!(!allowed("POST", "/mini-owner/support-contact"));
        assert!(allowed("GET", "/mini-owner/state?activePublications=true"));
        assert!(allowed("POST", "/mini-owner/publications/search"));
        assert!(!allowed("DELETE", "/mini-owner/publications/search"));
        for path in [
            "/mini-owner/members/search",
            "/mini-owner/invites/search",
            "/mini-owner/assets/check",
            "/mini-owner/learning",
        ] {
            assert!(allowed("POST", path));
            assert!(!allowed("GET", path));
            assert!(!allowed("DELETE", path));
            assert!(!allowed("POST", &format!("{path}?owner=other")));
        }
        assert!(allowed("GET", "/mini-owner/management/state"));
        assert!(allowed(
            "GET",
            "/mini-owner/management/state?omitPublications=true"
        ));
        assert!(!allowed("POST", "/mini-owner/management/state"));
        for path in [
            "https://evil.invalid/",
            "/admin-api/users",
            "/mini-owner/state?url=x",
            "/mini-owner/state?activePublications=true&url=x",
            "/mini-owner/../auth/login",
            "/mini-owner/invites/../../",
        ] {
            assert!(!allowed("GET", path));
            assert!(!allowed("PUT", path));
        }
        assert!(!allowed("PUT", "/mini-owner/grant"));
    }

    async fn http_fixture(
        replies: Vec<(u16, Value)>,
    ) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            tokio::time::timeout(Duration::from_secs(10), async move {
                let mut requests = Vec::new();
                for (status, body) in replies {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let mut bytes = Vec::new();
                    let header_end = loop {
                        let mut buffer = [0u8; 1024];
                        let read = stream.read(&mut buffer).await.unwrap();
                        assert!(read > 0);
                        bytes.extend_from_slice(&buffer[..read]);
                        assert!(bytes.len() < 64 * 1024);
                        if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
                            break end + 4;
                        }
                    };
                    let headers = String::from_utf8(bytes[..header_end].to_vec()).unwrap();
                    let length = headers.lines().find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length").then(|| value.trim().parse::<usize>().unwrap())
                    }).unwrap_or(0);
                    assert!(length < 64 * 1024);
                    while bytes.len() < header_end + length {
                        let mut buffer = [0u8; 1024];
                        let read = stream.read(&mut buffer).await.unwrap();
                        assert!(read > 0);
                        bytes.extend_from_slice(&buffer[..read]);
                    }
                    requests.push(String::from_utf8(bytes).unwrap());
                    let body = body.to_string();
                    let retry = if status == 429 { "Retry-After: 7\r\n" } else { "" };
                    let response = format!("HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\n{retry}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    stream.write_all(response.as_bytes()).await.unwrap();
                }
                requests
            }).await.expect("native bridge did not reach the expected HTTP routes")
        });
        (base, server)
    }

    fn signed_in(expires: Instant) -> MiniCloud {
        MiniCloud(Mutex::new(MiniCloudState {
            session: Some(Session {
                generation: 1,
                access: "synthetic-access-only".into(),
                refresh: "synthetic-refresh-only".into(),
                expires,
            }),
            next_generation: 2,
            login_in_flight: false,
            refresh_in_flight: None,
        }))
    }

    #[tokio::test]
    async fn rate_limit_metadata_survives_the_native_http_bridge() {
        let (base, server) =
            http_fixture(vec![(429, json!({"error":{"code":"RATE_LIMITED"}}))]).await;
        let error = request_at(
            &base,
            Method::POST,
            "/mini-owner/assets",
            json!({}),
            Some("test"),
        )
        .await
        .unwrap_err();
        let details: Value =
            serde_json::from_str(error.strip_prefix("TK_MINI_HTTP_ERROR:").unwrap()).unwrap();
        assert_eq!(details["status"], 429);
        assert_eq!(details["code"], "RATE_LIMITED");
        assert_eq!(details["retryAfterSeconds"], 7);
        assert_eq!(server.await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn member_removal_reaches_http_with_native_auth_then_refreshes_state() {
        let id = "00000000-0000-4000-8000-000000000001";
        let (base, server) = http_fixture(vec![
            (200, json!({"ok":true})),
            (200, json!({"members":[],"settings":{"usedQuota":0}})),
        ])
        .await;
        let state = signed_in(Instant::now() + Duration::from_secs(60));
        let deleted = owner_request(
            &state,
            &base,
            "DELETE",
            &format!("/mini-owner/members/{id}"),
            json!({}),
        )
        .await
        .unwrap();
        assert_eq!(deleted["ok"], true);
        let refreshed = owner_request(
            &state,
            &base,
            "GET",
            "/mini-owner/state?activePublications=true",
            json!({}),
        )
        .await
        .unwrap();
        assert_eq!(refreshed["members"], json!([]));
        let requests = server.await.unwrap();
        assert!(requests[0].starts_with(&format!(
            "DELETE /api/v1/mini-owner/members/{id} HTTP/1.1\r\n"
        )));
        assert!(
            requests[1]
                .starts_with("GET /api/v1/mini-owner/state?activePublications=true HTTP/1.1\r\n")
        );
        for request in requests {
            assert!(
                request
                    .to_lowercase()
                    .contains("authorization: bearer synthetic-access-only\r\n")
            );
            assert!(!request.contains("synthetic-refresh-only"));
        }
    }

    #[tokio::test]
    async fn member_removal_refreshes_expired_token_and_preserves_server_rejection() {
        let (base, server) = http_fixture(vec![
            (200, json!({"access_token":"new-test-access", "refresh_token":"new-test-refresh", "access_expires_in":900})),
            (403, json!({"error":{"message":"无权移除此成员"}})),
        ]).await;
        let state = signed_in(Instant::now());
        let error = owner_request(
            &state,
            &base,
            "DELETE",
            "/mini-owner/members/00000000-0000-4000-8000-000000000001",
            json!({}),
        )
        .await
        .unwrap_err();
        assert_eq!(error, "无权移除此成员");
        let requests = server.await.unwrap();
        assert!(requests[0].starts_with("POST /api/v1/auth/refresh HTTP/1.1\r\n"));
        assert!(requests[0].contains(r#""refresh_token":"synthetic-refresh-only""#));
        assert!(
            requests[1]
                .to_lowercase()
                .contains("authorization: bearer new-test-access\r\n")
        );
    }

    #[tokio::test]
    async fn invalid_or_unauthenticated_member_removal_stops_before_network() {
        let state = MiniCloud::default();
        let base = "http://127.0.0.1:1/api/v1";
        assert_eq!(
            owner_request(
                &state,
                base,
                "DELETE",
                "/mini-owner/members/not-a-uuid",
                json!({})
            )
            .await
            .unwrap_err(),
            "不支持的小程序管理操作"
        );
        assert_eq!(
            owner_request(
                &state,
                base,
                "DELETE",
                "/mini-owner/members/00000000-0000-4000-8000-000000000001",
                json!({})
            )
            .await
            .unwrap_err(),
            "请先登录小程序管理账号"
        );
    }

    #[tokio::test]
    async fn transient_refresh_failure_preserves_existing_session() {
        let (base, server) =
            http_fixture(vec![(503, json!({"error":{"message":"临时维护中"}}))]).await;
        let state = signed_in(Instant::now());
        let err = owner_request(&state, &base, "GET", "/mini-owner/state", json!({}))
            .await
            .unwrap_err();
        assert_eq!(err, "临时维护中");
        assert!(
            state.lock_state().session.is_some(),
            "503 临时故障不应清空当前登录态"
        );
        assert_eq!(server.await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn concurrent_transient_refresh_failure_shares_single_request_without_storm() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
        let (seen_tx, seen_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf).await.unwrap();
            let _ = seen_tx.send(());
            let _ = release_rx.await;
            let body = r#"{"error":{"message":"临时维护中"}}"#;
            let resp = format!(
                "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(resp.as_bytes()).await.unwrap();
            // 确认短时间内没有第二个 /auth/refresh 重试风暴到达
            let extra = tokio::time::timeout(Duration::from_millis(120), listener.accept()).await;
            assert!(
                extra.is_err(),
                "并发瞬时失败不应触发二次 /auth/refresh 重试风暴"
            );
        });

        let state = Arc::new(signed_in(Instant::now()));
        let s1 = Arc::clone(&state);
        let b1 = base.clone();
        let t1 = tokio::spawn(async move {
            owner_request(&s1, &b1, "GET", "/mini-owner/state", json!({})).await
        });
        seen_rx.await.unwrap();
        let s2 = Arc::clone(&state);
        let b2 = base.clone();
        let t2 = tokio::spawn(async move {
            owner_request(&s2, &b2, "GET", "/mini-owner/state", json!({})).await
        });
        // 等待第二个任务挂到 refresh_in_flight 上
        tokio::time::sleep(Duration::from_millis(30)).await;
        let _ = release_tx.send(());

        assert_eq!(t1.await.unwrap().unwrap_err(), "临时维护中");
        assert_eq!(t2.await.unwrap().unwrap_err(), "临时维护中");
        assert!(state.lock_state().refresh_in_flight.is_none());
        assert!(state.lock_state().session.is_some());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn aborted_refresh_leader_releases_in_flight_guard_for_waiters() {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
        let (seen_tx, seen_rx) = tokio::sync::oneshot::channel();
        let _server = tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf).await;
                let _ = seen_tx.send(());
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });

        let state = Arc::new(signed_in(Instant::now()));
        let s1 = Arc::clone(&state);
        let b1 = base.clone();
        let leader = tokio::spawn(async move {
            owner_request(&s1, &b1, "GET", "/mini-owner/state", json!({})).await
        });
        seen_rx.await.unwrap();
        let s2 = Arc::clone(&state);
        let b2 = base.clone();
        let waiter = tokio::spawn(async move {
            owner_request(&s2, &b2, "GET", "/mini-owner/state", json!({})).await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        leader.abort();
        let waiter_err = tokio::time::timeout(Duration::from_secs(2), waiter)
            .await
            .expect("leader 取消后等待者不应永久挂死")
            .unwrap()
            .unwrap_err();
        assert!(waiter_err.contains("中断"));
        assert!(state.lock_state().refresh_in_flight.is_none());
    }

    #[tokio::test]
    async fn generation_mismatch_prevents_cross_account_replay_on_401() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
        let (seen_tx, seen_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf).await.unwrap();
            let _ = seen_tx.send(());
            let _ = release_rx.await;
            let body = r#"{"error":{"message":"expired"}}"#;
            let resp = format!(
                "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(resp.as_bytes()).await.unwrap();
        });

        let state = Arc::new(signed_in(Instant::now() + Duration::from_secs(60)));
        let state_bg = Arc::clone(&state);
        let base_bg = base.clone();
        let req_task = tokio::spawn(async move {
            owner_request(&state_bg, &base_bg, "GET", "/mini-owner/state", json!({})).await
        });
        seen_rx.await.unwrap();
        // 在旧请求收到 401 前切换为新账号（代际递增）
        {
            let mut guard = state.lock_state();
            guard.session = Some(Session {
                generation: 2,
                access: "account-b-access".into(),
                refresh: "account-b-refresh".into(),
                expires: Instant::now() + Duration::from_secs(300),
            });
            guard.next_generation = 3;
        }
        let _ = release_tx.send(());
        let err = req_task.await.unwrap().unwrap_err();
        assert_eq!(err, "登录已过期，请重新登录小程序管理账号");
        {
            let guard = state.lock_state();
            assert_eq!(
                guard.session.as_ref().map(|s| s.access.as_str()),
                Some("account-b-access")
            );
        }
        server.await.unwrap();
    }

    #[tokio::test]
    #[ignore = "run through tools/release/check-mini-member-bridge.ps1 with an isolated cloud fixture"]
    async fn live_cloud_member_removal_contract() {
        let fixture_path =
            std::env::var("TK_MINI_BRIDGE_FIXTURE").expect("cloud test fixture required");
        let fixture: Value = serde_json::from_slice(&std::fs::read(fixture_path).unwrap()).unwrap();
        let base = fixture["base"].as_str().unwrap();
        let url = reqwest::Url::parse(base).unwrap();
        assert_eq!(url.scheme(), "http");
        assert_eq!(url.host_str(), Some("127.0.0.1"));
        assert_eq!(url.path(), "/api/v1");
        let id = fixture["memberId"].as_str().unwrap();
        assert!(uuid::Uuid::parse_str(id).is_ok());
        let state = MiniCloud(Mutex::new(MiniCloudState {
            session: Some(Session {
                generation: 1,
                access: fixture["token"].as_str().unwrap().into(),
                refresh: "unused-synthetic-refresh".into(),
                expires: Instant::now() + Duration::from_secs(60),
            }),
            next_generation: 2,
            login_in_flight: false,
            refresh_in_flight: None,
        }));
        let before = owner_request(
            &state,
            base,
            "GET",
            "/mini-owner/state?activePublications=true",
            json!({}),
        )
        .await
        .unwrap();
        assert_eq!(before["settings"]["usedQuota"], 1);
        let summary = owner_request(
            &state,
            base,
            "GET",
            "/mini-owner/management/state",
            json!({}),
        )
        .await
        .unwrap();
        assert_eq!(summary["members"], json!([]));
        assert_eq!(summary["settings"]["usedQuota"], 1);
        let page = owner_request(
            &state,
            base,
            "POST",
            "/mini-owner/members/search",
            json!({"keyword":"","status":"all","page":1,"pageSize":20}),
        )
        .await
        .unwrap();
        assert_eq!(page["items"][0]["id"], id);
        let invites = owner_request(
            &state,
            base,
            "POST",
            "/mini-owner/invites/search",
            json!({"keyword":"","status":"all","page":1,"pageSize":20}),
        )
        .await
        .unwrap();
        assert_eq!(invites["total"], 0);
        let assets = owner_request(
            &state,
            base,
            "POST",
            "/mini-owner/assets/check",
            json!({"ids":[]}),
        )
        .await
        .unwrap();
        assert_eq!(assets, json!([]));
        assert!(
            before["members"]
                .as_array()
                .unwrap()
                .iter()
                .any(|member| member["id"] == id)
        );
        let deleted = owner_request(
            &state,
            base,
            "DELETE",
            &format!("/mini-owner/members/{id}"),
            json!({}),
        )
        .await
        .unwrap();
        assert_eq!(deleted["ok"], true);
        let after = owner_request(
            &state,
            base,
            "GET",
            "/mini-owner/state?activePublications=true",
            json!({}),
        )
        .await
        .unwrap();
        assert_eq!(after["settings"]["usedQuota"], 0);
        assert!(
            !after["members"]
                .as_array()
                .unwrap()
                .iter()
                .any(|member| member["id"] == id)
        );
    }

    #[tokio::test]
    async fn logout_accepts_204_no_content_empty_body_while_200_empty_body_still_fails() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            for raw_response in [
                "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            ] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut bytes = Vec::new();
                let header_end = loop {
                    let mut buf = [0u8; 1024];
                    let n = stream.read(&mut buf).await.unwrap();
                    assert!(n > 0);
                    bytes.extend_from_slice(&buf[..n]);
                    if let Some(pos) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let headers = String::from_utf8(bytes[..header_end].to_vec()).unwrap();
                let content_len = headers
                    .lines()
                    .find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                while bytes.len() < header_end + content_len {
                    let mut buf = [0u8; 1024];
                    let n = stream.read(&mut buf).await.unwrap();
                    assert!(n > 0);
                    bytes.extend_from_slice(&buf[..n]);
                }
                requests.push(String::from_utf8(bytes).unwrap());
                stream.write_all(raw_response.as_bytes()).await.unwrap();
            }
            requests
        });

        // 1. 登出收到 204 No Content 空响应体时必须成功且清空本地会话
        let state = signed_in(Instant::now() + Duration::from_secs(60));
        logout_at(&state, &base)
            .await
            .expect("204 No Content 登出响应必须被接受");
        assert!(
            state.lock_state().session.is_none(),
            "登出后必须清空本地会话"
        );

        // 2. 200 OK 空响应体仍必须返回响应格式错误，防止静默吞掉异常空响应
        let err = request_at(&base, Method::GET, "/mini-owner/state", json!({}), None)
            .await
            .expect_err("200 OK 空响应体必须继续报错");
        assert_eq!(err, "服务器响应格式无效");

        let requests = server.await.unwrap();
        assert!(requests[0].starts_with("POST /api/v1/auth/logout HTTP/1.1\r\n"));
        assert!(requests[1].starts_with("GET /api/v1/mini-owner/state HTTP/1.1\r\n"));
    }
}

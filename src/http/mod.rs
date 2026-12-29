//! `gitforge-mcp http`: MCP over Streamable HTTP, for clients that can't
//! start a program on this machine.
//!
//! Each repository has its own address, and each client its own token. A
//! client gets one [`GitforgeServer`] per repository it may use, so its
//! waits, and what it was told is available, are never another client's.
//! There are no MCP sessions: the token on each request says whose it is.
//!
//! Every call acts on the forge as this server's own account. `plan` holds
//! what each client may do with it, and `capability::Grant` what that means.
//!
//! It doesn't encrypt. It listens on the loopback address, or behind a proxy
//! that does.

pub mod plan;
pub mod token;

use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::cache::Cache;
use crate::context::{self, Options};
use crate::remote::RepoSource;
use crate::server::GitforgeServer;
use plan::Plan;
use token::TokenHash;

/// The largest request read. `actions_config` values, the largest argument,
/// are at most 48 KiB.
const MAX_REQUEST_BYTES: usize = 256 * 1024;
/// How long stopping waits for calls in progress. Docker kills a container
/// 10 seconds after asking it to stop.
const STOP_WITHIN: Duration = Duration::from_secs(8);

type Service = StreamableHttpService<GitforgeServer, NeverSessionManager>;

/// A client's token, and what it opens.
struct Door {
    token: TokenHash,
    services: HashMap<String, Service>,
}

/// The server, listening but not yet answering.
pub struct Http {
    listener: TcpListener,
    doors: Vec<Door>,
    servers: Vec<GitforgeServer>,
    calls: TaskTracker,
    stopping: CancellationToken,
    /// Ends the replies still open when time is up.
    cut: CancellationToken,
}

impl Http {
    /// Listens as `plan` says. `options` gives the config file and whether
    /// the whole server is read-only.
    pub async fn bind(plan: &Plan, options: &Options) -> std::io::Result<Self> {
        let listener = TcpListener::bind(plan.listen).await?;
        let calls = TaskTracker::new();
        let stopping = CancellationToken::new();
        let cut = CancellationToken::new();
        let transport = StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .with_max_request_body_bytes(MAX_REQUEST_BYTES)
            .with_allowed_hosts(hosts(plan, listener.local_addr()?))
            .with_allowed_origins(plan.origins.clone())
            .enforce_origin_validation()
            .with_cancellation_token(cut.clone());
        let mut servers = Vec::new();
        let mut doors = Vec::new();
        for client in &plan.clients {
            let mut services = HashMap::new();
            for access in &client.repositories {
                let server = GitforgeServer::new(
                    Options {
                        source: RepoSource::Url(access.url.clone()),
                        client: Some(context::Client {
                            config: plan.config.clone(),
                            name: client.name.clone(),
                            grants: access.grants.clone(),
                            calls: calls.clone(),
                            stopping: stopping.clone(),
                        }),
                        ..options.clone()
                    },
                    Cache::disabled(),
                );
                servers.push(server.clone());
                services.insert(
                    access.path.clone(),
                    StreamableHttpService::new(
                        move || Ok(server.clone()),
                        Arc::new(NeverSessionManager::default()),
                        transport.clone(),
                    ),
                );
            }
            doors.push(Door {
                token: client.token,
                services,
            });
        }
        Ok(Self {
            listener,
            doors,
            servers,
            calls,
            stopping,
            cut,
        })
    }

    pub fn address(&self) -> std::io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Answers until `stop` resolves, then lets calls in progress finish.
    /// Waits for CI are ended: they change nothing.
    pub async fn serve(
        self,
        stop: impl Future<Output = ()> + Send + 'static,
    ) -> std::io::Result<()> {
        let routes = Router::new()
            .fallback(answer)
            .with_state(Arc::new(self.doors));
        let stopping = self.stopping.clone();
        let answering = axum::serve(self.listener, routes)
            .with_graceful_shutdown(async move { stopping.cancelled().await })
            .into_future();
        let mut answering = std::pin::pin!(answering);
        tokio::select! {
            ended = &mut answering => return ended,
            () = stop => {}
        }
        self.stopping.cancel();
        for server in &self.servers {
            server.stop_waits();
        }
        self.calls.close();
        let finished = tokio::time::timeout(STOP_WITHIN, async {
            self.calls.wait().await;
            answering.await
        })
        .await;
        self.cut.cancel();
        match finished {
            Ok(ended) => ended,
            Err(_) => {
                tracing::warn!("stopped with {} calls still in progress", self.calls.len());
                Ok(())
            }
        }
    }
}

/// The names this server answers to in `Host`. A web page can make its own
/// name resolve to this machine; it can't make that name be one of these.
fn hosts(plan: &Plan, listening: SocketAddr) -> Vec<String> {
    let port = listening.port();
    let mut hosts: Vec<String> = ["127.0.0.1", "localhost", "[::1]"]
        .iter()
        .map(|host| format!("{host}:{port}"))
        .collect();
    if let Some(url) = &plan.url
        && let Some(host) = url.host_str()
    {
        hosts.push(match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_owned(),
        });
    }
    hosts
}

async fn answer(State(doors): State<Arc<Vec<Door>>>, mut request: Request) -> Response {
    let given = bearer(request.headers()).map(TokenHash::of);
    request.headers_mut().remove(header::AUTHORIZATION);
    // Every door is tried, so the time taken doesn't say which was close.
    let opened = given.and_then(|given| {
        doors
            .iter()
            .fold(None, |found, door| match door.token.matches(&given) {
                true => Some(door),
                false => found,
            })
    });
    let Some(door) = opened else {
        return unauthorized(given.is_some());
    };
    for name in [header::ORIGIN, header::HOST] {
        if request.headers().get_all(name).iter().nth(1).is_some() {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    let Some(service) = door.services.get(request.uri().path()) else {
        // The same whether or not another client could open it.
        return (
            StatusCode::NOT_FOUND,
            "This token has no repository at this address.\n",
        )
            .into_response();
    };
    let mut service = service.clone();
    match tower_service::Service::call(&mut service, request).await {
        Ok(reply) => reply.map(Body::new),
        Err(never) => match never {},
    }
}

/// The token in `Authorization: Bearer <token>`.
fn bearer(headers: &HeaderMap) -> Option<&str> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let value = values.next()?;
    if values.next().is_some() {
        return None;
    }
    let (scheme, token) = value.to_str().ok()?.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim())
        .filter(|t| token::valid(t))
}

fn unauthorized(given: bool) -> Response {
    let challenge = if given {
        r#"Bearer realm="gitforge-mcp", error="invalid_token""#
    } else {
        r#"Bearer realm="gitforge-mcp""#
    };
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, challenge)],
        "This server needs a client token: Authorization: Bearer <token>.\n",
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_bearer_token_is_read() {
        let token = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::AUTHORIZATION, value.parse().unwrap());
            bearer(&headers).map(str::to_owned)
        };
        assert_eq!(token("Bearer abc").as_deref(), Some("abc"));
        assert_eq!(token("bearer  abc ").as_deref(), Some("abc"));
        for wrong in ["", "Bearer", "Bearer ", "abc", "Basic abc"] {
            assert_eq!(token(wrong), None, "{wrong:?}");
        }
        assert_eq!(bearer(&HeaderMap::new()), None);
    }
}

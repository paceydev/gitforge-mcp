//! Who may talk to the local server.
//!
//! It listens on the loopback address, but that keeps out only other
//! machines. Any web page the user has open can send requests to it, a
//! hostile name can be made to resolve to 127.0.0.1 (DNS rebinding), and
//! other accounts on the machine can connect. So a request must:
//!
//! - name this server in `Host`, which a rebound name doesn't;
//! - not come from another site (`Origin`, `Sec-Fetch-Site`);
//! - carry the session cookie, which only the link printed in the terminal
//!   gives, once.
//!
//! Every reply forbids framing, and scripts from anywhere but here.

use std::sync::{Mutex, PoisonError};

use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use base64::Engine;

const KEY_BYTES: usize = 32;
/// The path of the link printed in the terminal.
pub const OPEN: &str = "/open";

const NO_SESSION: &str = "Open the link that `gitforge-mcp ui` printed in the terminal. \
It works once; to open the page in another browser, stop the command and run it again.\n";

const HEADERS: &[(&str, &str)] = &[
    (
        "content-security-policy",
        "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; \
connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
    ),
    ("x-content-type-options", "nosniff"),
    ("x-frame-options", "DENY"),
    ("referrer-policy", "no-referrer"),
    ("cache-control", "no-store"),
    ("cross-origin-resource-policy", "same-origin"),
    ("cross-origin-opener-policy", "same-origin"),
];

/// 256 random bits, safe in a URL and a cookie.
fn random_key() -> String {
    let mut bytes = [0u8; KEY_BYTES];
    dryoc::rng::copy_randombytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Compares without stopping at the first difference.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

pub struct Guard {
    port: u16,
    /// The key in the printed link, until it is used.
    launch: Mutex<Option<String>>,
    session: String,
}

impl Guard {
    pub fn new(port: u16) -> Self {
        Guard {
            port,
            launch: Mutex::new(Some(random_key())),
            session: random_key(),
        }
    }

    /// The link to print; `None` once it was used.
    pub fn link(&self) -> Option<String> {
        let launch = self.launch.lock().unwrap_or_else(PoisonError::into_inner);
        launch
            .as_ref()
            .map(|key| format!("http://127.0.0.1:{}{OPEN}?key={key}", self.port))
    }

    /// Cookies are shared by every port of a host, so the name has it.
    fn cookie(&self) -> String {
        format!("gitforge_ui_{}", self.port)
    }

    fn hosts(&self) -> [String; 2] {
        ["127.0.0.1", "localhost"].map(|name| format!("{name}:{}", self.port))
    }

    fn has_session(&self, headers: &HeaderMap) -> bool {
        let name = self.cookie();
        headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .filter_map(|pair| pair.trim().split_once('='))
            .any(|(key, value)| key == name && same(value, &self.session))
    }

    /// Takes the launch key if `given` is it. It can't be used again.
    fn launched(&self, given: &str) -> bool {
        let mut launch = self.launch.lock().unwrap_or_else(PoisonError::into_inner);
        let right = launch.as_deref().is_some_and(|key| same(key, given));
        if right {
            *launch = None;
        }
        right
    }

    /// Why a request is refused before anything looks at its path.
    fn refusal(&self, method: &Method, headers: &HeaderMap) -> Option<(StatusCode, &'static str)> {
        let text = |name: HeaderName| headers.get(name).map(|v| v.to_str().unwrap_or(""));
        let host = text(header::HOST).unwrap_or("");
        if !self.hosts().iter().any(|h| h == host) {
            return Some((
                StatusCode::MISDIRECTED_REQUEST,
                "This server only answers to its own address.\n",
            ));
        }
        let own_origin = |origin: &str| origin.strip_prefix("http://") == Some(host);
        let site = text(HeaderName::from_static("sec-fetch-site"));
        if text(header::ORIGIN).is_some_and(|o| !own_origin(o))
            || site.is_some_and(|s| !matches!(s, "same-origin" | "none"))
        {
            return Some((
                StatusCode::FORBIDDEN,
                "Requests from other sites are refused.\n",
            ));
        }
        if !matches!(*method, Method::GET | Method::HEAD) {
            return Some((
                StatusCode::METHOD_NOT_ALLOWED,
                "This server only shows CI; it changes nothing.\n",
            ));
        }
        None
    }

    /// The answer to a request that goes no further; `None` lets it through.
    fn stop(&self, request: &Request) -> Option<Response> {
        let headers = request.headers();
        if let Some(refused) = self.refusal(request.method(), headers) {
            return Some(refused.into_response());
        }
        let known = self.has_session(headers);
        if request.uri().path() == OPEN {
            // A reload of the link by the browser that used it is fine.
            if known {
                return Some(home(None));
            }
            let query = request.uri().query().unwrap_or("");
            let key = url::form_urlencoded::parse(query.as_bytes())
                .find(|(name, _)| name == "key")
                .map(|(_, value)| value.into_owned())
                .unwrap_or_default();
            if self.launched(&key) {
                let cookie = format!(
                    "{}={}; Path=/; HttpOnly; SameSite=Strict",
                    self.cookie(),
                    self.session
                );
                return Some(home(HeaderValue::from_str(&cookie).ok()));
            }
        }
        (!known).then(|| (StatusCode::FORBIDDEN, NO_SESSION).into_response())
    }
}

fn home(cookie: Option<HeaderValue>) -> Response {
    let mut reply = (StatusCode::SEE_OTHER, [(header::LOCATION, "/")]).into_response();
    if let Some(cookie) = cookie {
        reply.headers_mut().insert(header::SET_COOKIE, cookie);
    }
    reply
}

pub async fn check(
    State(guard): State<std::sync::Arc<Guard>>,
    request: Request,
    next: Next,
) -> Response {
    let mut reply = match guard.stop(&request) {
        None => next.run(request).await,
        Some(reply) => reply,
    };
    for (name, value) in HEADERS {
        reply.headers_mut().insert(
            HeaderName::from_static(name),
            HeaderValue::from_static(value),
        );
    }
    reply
}

#[cfg(test)]
mod tests {
    use super::*;

    const PORT: u16 = 4000;

    fn request(path: &str, headers: &[(&str, &str)]) -> Request {
        let mut request = Request::builder().uri(path);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        request.body(axum::body::Body::empty()).unwrap()
    }

    fn status(guard: &Guard, path: &str, headers: &[(&str, &str)]) -> StatusCode {
        guard
            .stop(&request(path, headers))
            .map_or(StatusCode::OK, |reply| reply.status())
    }

    const HOST: (&str, &str) = ("host", "127.0.0.1:4000");

    #[test]
    fn only_its_own_address_is_answered() {
        let guard = Guard::new(PORT);
        let cookie = format!("{}={}", guard.cookie(), guard.session);
        let cookie = ("cookie", cookie.as_str());
        for host in ["127.0.0.1:4000", "localhost:4000"] {
            assert_eq!(
                status(&guard, "/", &[("host", host), cookie]),
                StatusCode::OK
            );
        }
        for host in [
            "attacker.example.com:4000",
            "127.0.0.1",
            "127.0.0.1:4001",
            "localhost.example.com:4000",
            "",
        ] {
            assert_eq!(
                status(&guard, "/", &[("host", host), cookie]),
                StatusCode::MISDIRECTED_REQUEST,
                "{host}"
            );
        }
        assert_eq!(
            status(&guard, "/", &[cookie]),
            StatusCode::MISDIRECTED_REQUEST
        );
    }

    #[test]
    fn other_sites_are_refused_even_with_the_cookie() {
        let guard = Guard::new(PORT);
        let cookie = format!("{}={}", guard.cookie(), guard.session);
        let cookie = ("cookie", cookie.as_str());
        for from in [
            ("origin", "https://attacker.example.com"),
            ("origin", "http://127.0.0.1:4001"),
            ("origin", "null"),
            ("sec-fetch-site", "cross-site"),
            // Another port of this machine.
            ("sec-fetch-site", "same-site"),
        ] {
            assert_eq!(
                status(&guard, "/api/context", &[HOST, cookie, from]),
                StatusCode::FORBIDDEN,
                "{from:?}"
            );
        }
        for from in [
            ("origin", "http://127.0.0.1:4000"),
            ("sec-fetch-site", "same-origin"),
            ("sec-fetch-site", "none"),
        ] {
            assert_eq!(status(&guard, "/", &[HOST, cookie, from]), StatusCode::OK);
        }
    }

    #[test]
    fn the_link_works_once_and_gives_the_cookie() {
        let guard = Guard::new(PORT);
        let link = guard.link().unwrap();
        let path = link.strip_prefix("http://127.0.0.1:4000").unwrap();
        assert_eq!(status(&guard, "/", &[HOST]), StatusCode::FORBIDDEN);
        assert_eq!(
            status(&guard, "/open?key=wrong", &[HOST]),
            StatusCode::FORBIDDEN
        );
        let reply = guard.stop(&request(path, &[HOST])).unwrap();
        assert_eq!(reply.status(), StatusCode::SEE_OTHER);
        assert_eq!(reply.headers()[header::LOCATION], "/");
        let cookie = reply.headers()[header::SET_COOKIE].to_str().unwrap();
        assert!(cookie.ends_with("; HttpOnly; SameSite=Strict"), "{cookie}");
        assert!(!cookie.contains(path.rsplit('=').next().unwrap()));
        let pair = cookie.split(';').next().unwrap();
        assert_eq!(
            status(&guard, "/", &[HOST, ("cookie", pair)]),
            StatusCode::OK
        );
        assert_eq!(status(&guard, path, &[HOST]), StatusCode::FORBIDDEN);
        assert!(guard.link().is_none());
        // The browser that has the cookie can reload the link.
        assert_eq!(
            status(&guard, path, &[HOST, ("cookie", pair)]),
            StatusCode::SEE_OTHER
        );
    }

    #[test]
    fn nothing_but_reading_is_answered() {
        let guard = Guard::new(PORT);
        let headers = request("/", &[HOST]);
        for method in [Method::POST, Method::PUT, Method::DELETE, Method::OPTIONS] {
            let refused = guard.refusal(&method, headers.headers()).unwrap();
            assert_eq!(refused.0, StatusCode::METHOD_NOT_ALLOWED);
        }
    }
}

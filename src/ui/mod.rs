//! `gitforge-mcp ui`: a page on this machine that draws the bound
//! repository's CI runs and workflow files as dependency graphs.
//!
//! The page is in the binary. `guard` decides who may ask for it, `data`
//! what they get. It reads only: the session is opened read-only, and no
//! route changes anything.

mod data;
mod guard;
mod replies;

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::Arc;

use axum::Router;
use axum::extract::{RawQuery, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::{Value, json};
use tokio::net::TcpListener;

use crate::cache::Cache;
use crate::context::Options;
use crate::graph::Group;
use crate::run_ref::RunRef;
use crate::server::GitforgeServer;
use crate::tools::{Target, ToolError};
use data::{Data, RunId, View};
use guard::Guard;

const HTML: &str = include_str!("page/index.html");
const SCRIPT: &str = include_str!("page/app.js");
const STYLE: &str = include_str!("page/style.css");
const ICON: &str = include_str!("page/icon.svg");

/// The page's server, listening but not yet answering.
pub struct Ui {
    listener: TcpListener,
    guard: Arc<Guard>,
    data: Arc<Data>,
}

impl Ui {
    /// Listens on `port` of the loopback address, or on a free one for 0.
    pub async fn bind(options: Options, cache: Cache, port: u16) -> std::io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
        let port = listener.local_addr()?.port();
        let options = Options {
            read_only: true,
            ..options
        };
        Ok(Ui {
            listener,
            guard: Arc::new(Guard::new(port)),
            data: Arc::new(Data::new(GitforgeServer::new(options, cache))),
        })
    }

    /// The link that opens the page, once.
    pub fn link(&self) -> String {
        self.guard.link().unwrap_or_default()
    }

    /// Answers until the process ends.
    pub async fn serve(self) -> std::io::Result<()> {
        let routes = Router::new()
            .route("/", get(|| asset("text/html; charset=utf-8", HTML)))
            .route(
                "/app.js",
                get(|| asset("text/javascript; charset=utf-8", SCRIPT)),
            )
            .route(
                "/style.css",
                get(|| asset("text/css; charset=utf-8", STYLE)),
            )
            .route("/icon.svg", get(|| asset("image/svg+xml", ICON)))
            .route("/api/context", get(context))
            .route("/api/commit", get(commit))
            .route("/api/graph", get(graph))
            .route("/api/estimate", get(estimate))
            .route("/api/preview", get(preview))
            .route("/api/recent", get(recent))
            .route("/api/log", get(log))
            .fallback(|| async { (StatusCode::NOT_FOUND, "There is nothing here.\n") })
            .with_state(self.data)
            .layer(axum::middleware::from_fn_with_state(
                self.guard,
                guard::check,
            ));
        axum::serve(self.listener, routes).await
    }
}

async fn asset(kind: &'static str, body: &'static str) -> Response {
    ([(header::CONTENT_TYPE, kind)], body).into_response()
}

/// A request's parameters.
struct Query(HashMap<String, String>);

impl Query {
    fn of(raw: RawQuery) -> Self {
        let raw = raw.0.unwrap_or_default();
        Query(
            url::form_urlencoded::parse(raw.as_bytes())
                .into_owned()
                .filter(|(_, value)| !value.is_empty())
                .collect(),
        )
    }

    fn take(&mut self, name: &str) -> Result<String, Refused> {
        self.0
            .remove(name)
            .ok_or_else(|| Refused::Request(format!("the request has no `{name}`")))
    }

    fn run(&mut self) -> Result<Option<RunRef>, Refused> {
        self.0
            .remove("run")
            .map(|v| v.parse().map_err(Refused::Request))
            .transpose()
    }

    fn view(&mut self) -> Result<View, Refused> {
        let Some(names) = self.0.remove("group") else {
            return Ok(View::Whole);
        };
        let groups = names
            .split(',')
            .map(|name| {
                Group::named(name)
                    .ok_or_else(|| Refused::Request(format!("there is no group {name:?}")))
            })
            .collect::<Result<_, _>>()?;
        Ok(View::Grouped {
            groups,
            keep: self.0.remove("keep"),
        })
    }

    fn run_id(&mut self) -> Result<RunId, Refused> {
        Ok(match self.run()? {
            Some(named) => RunId::Named(named),
            None => RunId::Outside {
                sha: self.take("sha")?,
                system: self.take("system")?,
            },
        })
    }
}

enum Refused {
    /// The request itself is wrong.
    Request(String),
    /// The forge, or what the session may do, says no.
    Forge(String),
}

impl From<ToolError> for Refused {
    fn from(e: ToolError) -> Self {
        Refused::Forge(e.0)
    }
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        let (status, why) = match self {
            Refused::Request(why) => (StatusCode::BAD_REQUEST, why),
            Refused::Forge(why) => (StatusCode::BAD_GATEWAY, why),
        };
        let mut reply = Json(json!({ "error": why })).into_response();
        *reply.status_mut() = status;
        reply
    }
}

struct Json(Value);

impl IntoResponse for Json {
    fn into_response(self) -> Response {
        let kind = [(header::CONTENT_TYPE, "application/json")];
        (kind, self.0.to_string()).into_response()
    }
}

type Answer = Result<Json, Refused>;

async fn context(State(data): State<Arc<Data>>) -> Answer {
    Ok(Json(data.context().await?))
}

async fn commit(State(data): State<Arc<Data>>, raw: RawQuery) -> Answer {
    let mut query = Query::of(raw);
    let target = Target {
        run: query.run()?,
        sha: query.take("sha").ok(),
        branch: query.take("branch").ok(),
    };
    Ok(Json(data.commit(target).await?))
}

async fn graph(State(data): State<Arc<Data>>, raw: RawQuery) -> Answer {
    let mut query = Query::of(raw);
    let id = query.run_id()?;
    let view = query.view()?;
    Ok(Json(data.graph(&id, &view).await?))
}

async fn estimate(State(data): State<Arc<Data>>, raw: RawQuery) -> Answer {
    let id = Query::of(raw).run_id()?;
    Ok(Json(data.estimate(&id).await?))
}

async fn preview(State(data): State<Arc<Data>>, raw: RawQuery) -> Answer {
    let mut query = Query::of(raw);
    let (sha, path) = (query.take("sha")?, query.take("workflow")?);
    Ok(Json(data.preview(sha, path).await?))
}

async fn recent(State(data): State<Arc<Data>>, raw: RawQuery) -> Answer {
    let named = Query::of(raw)
        .run()?
        .ok_or_else(|| Refused::Request("the request has no `run`".into()))?;
    Ok(Json(data.recent(named).await?))
}

async fn log(State(data): State<Arc<Data>>, raw: RawQuery) -> Answer {
    let mut query = Query::of(raw);
    let node = query.take("job")?;
    let id = query.run_id()?;
    Ok(Json(data.log(&id, &node).await?))
}

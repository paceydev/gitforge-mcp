//! `gitforge-mcp ui` as a process, and a client signed in to its page.

use std::path::Path;
use std::process::Stdio;

use reqwest::header::{COOKIE, LOCATION, SET_COOKIE};
use reqwest::{Client, Response, StatusCode};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Child;

/// The running command, and a client that has opened its link.
pub struct Page {
    _process: Child,
    pub base: String,
    pub link: String,
    pub cookie: String,
    pub http: Client,
}

impl Page {
    pub async fn open(dir: &Path, env: &[(&str, &str)]) -> Self {
        let mut process = super::command(dir, env)
            .arg("ui")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(process.stdout.take().unwrap()).lines();
        let link = lines.next_line().await.unwrap().unwrap();
        let http = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let opened = http.get(&link).send().await.unwrap();
        assert_eq!(opened.status(), StatusCode::SEE_OTHER);
        assert_eq!(opened.headers()[LOCATION], "/");
        let cookie = opened.headers()[SET_COOKIE].to_str().unwrap();
        Page {
            base: link.split("/open").next().unwrap().to_owned(),
            cookie: cookie.split(';').next().unwrap().to_owned(),
            _process: process,
            link,
            http,
        }
    }

    pub async fn get(&self, path: &str) -> Response {
        self.http
            .get(format!("{}{path}", self.base))
            .header(COOKIE, &self.cookie)
            .send()
            .await
            .unwrap()
    }

    pub async fn json(&self, path: &str) -> Value {
        let reply = self.get(path).await;
        let status = reply.status();
        let text = reply.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{path}: {text}");
        serde_json::from_str(&text).unwrap()
    }
}

/// The job drawn with `name`.
pub fn node<'a>(reply: &'a Value, name: &str) -> &'a Value {
    let nodes = reply["graph"]["nodes"].as_array().unwrap();
    nodes.iter().find(|n| n["name"] == name).unwrap()
}

/// The graph's lines, as "from > to", in name order.
pub fn edges(reply: &Value) -> Vec<String> {
    let name = |n: &Value| {
        let node = &reply["graph"]["nodes"][n.as_u64().unwrap() as usize];
        node["name"].as_str().unwrap().to_owned()
    };
    let list = reply["graph"]["edges"].as_array().unwrap();
    let mut found: Vec<String> = list
        .iter()
        .map(|e| format!("{} > {}", name(&e["from"]), name(&e["to"])))
        .collect();
    found.sort();
    found
}

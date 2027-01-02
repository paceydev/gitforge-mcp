//! Operator-selected bindings. Only the advertised schema combines capabilities.
//! A request goes through exactly one server's gates, probe and credential lookup.
use super::*;
use std::collections::BTreeMap;

impl GitforgeServer {
    pub fn with_repositories(mut self, targets: &[String]) -> Result<Self, String> {
        if self.inner.options.client.is_some() && !targets.is_empty() {
            return Err("HTTP clients use their configured repository grants".into());
        }
        let mut repositories = BTreeMap::new();
        for target in targets {
            let (alias, url) = target
                .split_once('=')
                .ok_or("--allow-repo requires ALIAS=URL")?;
            if alias.is_empty()
                || !alias
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                || repositories.contains_key(alias)
            {
                return Err(
                    "repository aliases must be unique and contain only letters, digits, - or _"
                        .into(),
                );
            }
            let parsed = url::Url::parse(url).map_err(|_| "invalid repository URL")?;
            if !matches!(parsed.scheme(), "https" | "http")
                || !parsed.has_host()
                || !parsed.username().is_empty()
                || parsed.password().is_some()
                || parsed.query().is_some()
                || parsed.fragment().is_some()
            {
                return Err(
                    "use a repository HTTP(S) URL without credentials, query or fragment".into(),
                );
            }
            let options = Options {
                source: RepoSource::Url(url.to_owned()),
                ..self.inner.options.clone()
            };
            repositories.insert(
                alias.to_owned(),
                Self::new(options, self.inner.cache.clone()),
            );
        }
        self.repositories = Arc::new(repositories);
        Ok(self)
    }

    pub(super) fn select_repository(
        &self,
        args: Option<&mut serde_json::Map<String, Value>>,
    ) -> Result<&Self, String> {
        let Some(selector) = args.and_then(|m| m.remove("repository")) else {
            return Ok(self);
        };
        selector
            .as_str()
            .and_then(|key| self.repositories.get(key))
            .ok_or_else(|| {
                "unknown repository alias; omit repository for the default target".into()
            })
    }

    pub(super) async fn advertised_tools(&self) -> Vec<Tool> {
        if self.repositories.is_empty() {
            let caps = tokio::time::timeout(FIRST_PROBE_TIMEOUT, self.report())
                .await
                .ok()
                .and_then(|report| report.capabilities);
            return offered(self.tool_router.list_all(), caps.as_ref());
        }
        let mut caps = Capabilities(Vec::new());
        let mut probes = tokio::task::JoinSet::new();
        for target in std::iter::once(self).chain(self.repositories.values()) {
            let target = target.clone();
            probes.spawn(async move { target.report().await.capabilities });
        }
        let _ = tokio::time::timeout(FIRST_PROBE_TIMEOUT, async {
            while let Some(result) = probes.join_next().await {
                if let Ok(Some(c)) = result {
                    caps.0.extend(c.0);
                }
            }
        })
        .await;
        let mut tools = offered(self.tool_router.list_all(), Some(&caps));
        let selector = serde_json::json!({
            "type": "string",
            "enum": self.repositories.keys().collect::<Vec<_>>(),
            "description": "Configured repository alias for this call only. Omit for the default checkout. Check forge_context for access on this target."
        });
        for tool in &mut tools {
            let schema = Arc::make_mut(&mut tool.input_schema);
            let properties = schema
                .entry("properties")
                .or_insert_with(|| serde_json::json!({}));
            properties["repository"] = selector.clone();
        }
        tools
    }
}

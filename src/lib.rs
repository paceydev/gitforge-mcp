//! gitforge-mcp: an MCP server for CI, pull requests and repository
//! settings on Gitea, Forgejo, GitHub and GitLab. Each server is bound to one
//! repository.

pub mod actions_config;
pub mod auth;
pub mod cache;
pub mod capability;
pub mod ci;
mod concurrent;
pub mod config;
pub mod config_report;
pub mod context;
pub mod estimate;
pub mod external;
pub mod forge;
pub mod graph;
pub mod history;
pub mod http;
pub mod init;
pub mod logs;
pub mod pulls;
pub mod remote;
pub mod repo_settings;
pub mod run_ref;
pub mod runners;
pub mod secret;
pub mod server;
pub mod settings;
pub mod site;
pub mod tools;
pub mod ui;
pub mod version;

//! GitLab: gitlab.com and self-managed servers, through REST v4.
//!
//! Where it differs from the other forges:
//!
//! - A project can sit in groups inside groups, and the API takes its whole
//!   path as one percent-encoded segment.
//! - CI is pipelines, not workflow runs. `ci` says what that changes, and
//!   which pipelines are a commit's CI at all.
//! - A pull request is a merge request, known by its `iid` in the project.
//!   How it merges is the project's setting, not the caller's choice.
//! - Access is a level (Developer 30, Maintainer 40), from the project or
//!   from a group above it.
//! - The version endpoint takes a sign-in, so anonymously a self-managed
//!   server's version is unknown. gitlab.com is always current.

mod ci;
mod control;
mod hooks;
mod jobs;
mod needs;
mod pulls;
mod reviews;
mod runners;
mod settings;
mod write;

use serde::Deserialize;
use url::Url;

use super::http::{Http, TokenScheme};
use super::{ApiError, Forge, Permissions, RepoInfo, ServerInfo, User, segment};
use crate::auth::Credential;
use crate::ci::{Dispatched, Job, Run, RunsOf};
use crate::graph::JobNeeds;
use crate::pulls::{MergeStyle, NewPullRequest, PullRequest, Review, StateFilter, StatusChecks};
use crate::remote::RepoRef;
use crate::runners::RunnerReport;
use crate::settings::{Delivery, Done, Item, Op};
use crate::version::{ForgeKind, GITLAB_COM, Version};

/// GitLab's largest page.
const PAGE_SIZE: usize = 100;
/// The access levels that fold into push and admin.
const DEVELOPER: u64 = 30;
const MAINTAINER: u64 = 40;

pub struct Gitlab {
    http: Http,
    api: String,
    /// The path the server is served under, without slashes around it.
    served_under: String,
    server: ServerInfo,
}

#[derive(Deserialize)]
struct VersionBody {
    version: String,
}

impl Gitlab {
    /// Tokens of every kind (personal, project, group, OAuth) are taken as
    /// `Bearer`.
    pub async fn connect(
        host: &str,
        base: &Url,
        credential: Option<Credential>,
        detected_by: &str,
    ) -> Result<Self, ApiError> {
        let http = Http::new(host, credential, TokenScheme::Bearer);
        let api = super::join(base, "/api/v4");
        let version_raw = if host.eq_ignore_ascii_case(GITLAB_COM) {
            None
        } else {
            Some(
                match http
                    .get_json::<VersionBody>(&format!("{api}/version"))
                    .await
                {
                    Ok(body) => body.version,
                    // Anonymous, or a token that may not ask.
                    Err(ApiError::Refused { .. }) => "unknown".to_owned(),
                    Err(e) => return Err(e),
                },
            )
        };
        Ok(Self {
            http,
            api,
            served_under: base.path().trim_matches('/').to_owned(),
            server: ServerInfo {
                kind: ForgeKind::Gitlab,
                version: version_raw.as_deref().and_then(Version::parse),
                version_raw,
                detected_by: detected_by.to_owned(),
            },
        })
    }

    /// True on gitlab.com, and on a server known to be at least `release`.
    /// One of unknown version gets the older of two endpoints: GitLab keeps
    /// a deprecated one until its next API version.
    fn at_least(&self, release: Version) -> bool {
        match (self.server.version, &self.server.version_raw) {
            (Some(version), _) => version >= release,
            (None, raw) => raw.is_none(),
        }
    }

    /// `path` under the project at `project`, its full path.
    fn project_api(&self, project: &str, path: &str) -> String {
        format!("{}/projects/{}{path}", self.api, segment(project))
    }

    /// The full path of the project a GitLab page belongs to:
    /// `https://gitlab.example.com/acme/widgets/-/pipelines/7` is
    /// `acme/widgets`'s.
    fn project_of(&self, web_url: &str) -> Option<String> {
        let url = Url::parse(web_url).ok()?;
        let (project, _) = url.path().split_once("/-/")?;
        let project = project.trim_matches('/');
        let project = match self.served_under.as_str() {
            "" => project,
            under => project.strip_prefix(under)?.trim_start_matches('/'),
        };
        (!project.is_empty()).then(|| project.to_owned())
    }

    async fn user(&self) -> Result<UserBody, ApiError> {
        self.http.get_json(&format!("{}/user", self.api)).await
    }

    async fn project(&self, repo: &RepoRef) -> Result<ProjectBody, ApiError> {
        self.http
            .get_json(&self.project_api(&repo.full_name(), ""))
            .await
    }

    /// The caller's access level. The project says it for a member, and for
    /// one of its group. Access through a group the project is shared with
    /// is only in the member list, and an administrator's in the user.
    async fn access_level(&self, repo: &RepoRef, body: &ProjectBody) -> u64 {
        let stated = body.permissions.as_ref().and_then(|p| {
            [&p.project_access, &p.group_access]
                .into_iter()
                .flatten()
                .map(|a| a.access_level)
                .max()
        });
        if stated.is_some_and(|level| level >= MAINTAINER) || !self.http.has_credential() {
            return stated.unwrap_or(0);
        }
        let Ok(user) = self.user().await else {
            return stated.unwrap_or(0);
        };
        if user.is_admin {
            return MAINTAINER;
        }
        let member: Option<AccessBody> = self
            .http
            .get_json_opt(
                &self.project_api(&repo.full_name(), &format!("/members/all/{}", user.id)),
            )
            .await
            .ok()
            .flatten();
        member.map(|m| m.access_level).max(stated).unwrap_or(0)
    }
}

/// `v` for a query string.
fn encode(v: &str) -> String {
    url::form_urlencoded::byte_serialize(v.as_bytes()).collect()
}

/// What this driver doesn't do yet. The capability table offers none of it.
fn unsupported<T>(what: &str) -> Result<T, ApiError> {
    Err(ApiError::Unsupported { what: what.into() })
}

#[derive(Deserialize)]
struct UserBody {
    id: u64,
    username: String,
    /// Sent only to administrators.
    #[serde(default)]
    is_admin: bool,
}

#[derive(Deserialize)]
struct ProjectBody {
    path_with_namespace: String,
    /// `null` until the first push.
    default_branch: Option<String>,
    #[serde(default)]
    visibility: String,
    #[serde(default)]
    archived: bool,
    permissions: Option<PermissionsBody>,
    /// `disabled`, `private` or `enabled`; sent only to those signed in.
    builds_access_level: Option<String>,
}

#[derive(Deserialize)]
struct PermissionsBody {
    project_access: Option<AccessBody>,
    group_access: Option<AccessBody>,
}

#[derive(Deserialize)]
struct AccessBody {
    access_level: u64,
}

impl Forge for Gitlab {
    fn server(&self) -> &ServerInfo {
        &self.server
    }

    async fn actions_config(
        &self,
        _repo: &RepoRef,
        _entry: crate::actions_config::EntryRequest<'_>,
    ) -> Result<serde_json::Value, ApiError> {
        unsupported("reading and changing CI/CD variables")
    }

    async fn whoami(&self) -> Result<User, ApiError> {
        let user = self.user().await?;
        Ok(User {
            login: user.username,
            site_admin: user.is_admin,
        })
    }

    async fn repository(&self, repo: &RepoRef) -> Result<RepoInfo, ApiError> {
        let body = self.project(repo).await?;
        let level = self.access_level(repo, &body).await;
        Ok(RepoInfo {
            full_name: body.path_with_namespace,
            default_branch: body.default_branch.unwrap_or_default(),
            private: body.visibility != "public",
            archived: body.archived,
            permissions: Permissions {
                admin: level >= MAINTAINER,
                push: level >= DEVELOPER,
                pull: true,
            },
            actions_enabled: body.builds_access_level.map(|l| l != "disabled"),
            auto_merge_allowed: None,
        })
    }

    async fn runs_for_commit(&self, repo: &RepoRef, sha: &str) -> Result<Vec<Run>, ApiError> {
        self.ci_runs_for_commit(repo, sha).await
    }

    async fn run_by_number(&self, repo: &RepoRef, number: u64) -> Result<Option<Run>, ApiError> {
        self.ci_run_by_id(repo, number).await
    }

    async fn run_by_id(&self, _repo: &RepoRef, _id: u64) -> Result<Option<Run>, ApiError> {
        Ok(None)
    }

    async fn recent_runs(
        &self,
        repo: &RepoRef,
        of: RunsOf<'_>,
        pages: u32,
        after: Option<u64>,
    ) -> Result<Vec<Run>, ApiError> {
        self.ci_recent_runs(repo, of, pages, after).await
    }

    async fn external_runs(&self, _repo: &RepoRef, _sha: &str) -> Result<Vec<Run>, ApiError> {
        unsupported("reading commit statuses apart from pipelines")
    }

    async fn has_runs(&self, repo: &RepoRef) -> Result<bool, ApiError> {
        self.ci_has_runs(repo).await
    }

    async fn jobs_of(&self, repo: &RepoRef, run: &Run) -> Result<Vec<Job>, ApiError> {
        self.ci_jobs_of(repo, run).await
    }

    async fn branch_head(&self, repo: &RepoRef, branch: &str) -> Result<Option<String>, ApiError> {
        self.ci_branch_head(repo, branch).await
    }

    async fn job_needs(
        &self,
        repo: &RepoRef,
        run: &Run,
    ) -> Result<Option<Vec<JobNeeds>>, ApiError> {
        self.ci_job_needs(repo, run).await.map(Some)
    }

    async fn repo_dir(
        &self,
        _repo: &RepoRef,
        _path: &str,
        _sha: &str,
    ) -> Result<Vec<String>, ApiError> {
        unsupported("listing a repository's files")
    }

    async fn repo_file(
        &self,
        _repo: &RepoRef,
        _path: &str,
        _sha: &str,
    ) -> Result<Option<String>, ApiError> {
        unsupported("reading a repository's files")
    }

    async fn job_log(
        &self,
        repo: &RepoRef,
        job: &Job,
        tail_bytes: Option<u64>,
    ) -> Result<(String, bool), ApiError> {
        self.ci_job_log(repo, job, tail_bytes).await
    }

    async fn runners(
        &self,
        repo: &RepoRef,
        _user: Option<&User>,
    ) -> Result<RunnerReport, ApiError> {
        self.ci_runners(repo).await
    }

    async fn pull_requests(
        &self,
        repo: &RepoRef,
        state: StateFilter,
        limit: u32,
    ) -> Result<Vec<PullRequest>, ApiError> {
        self.pulls_list(repo, state, limit).await
    }

    async fn pull_request(
        &self,
        repo: &RepoRef,
        number: u64,
    ) -> Result<Option<PullRequest>, ApiError> {
        Ok(self
            .pulls_get_raw(repo, number)
            .await?
            .map(|m| m.into_pull_request(true)))
    }

    fn conversation<'a>(
        &'a self,
        repo: &'a RepoRef,
        number: u64,
    ) -> super::conversation::Conversation<'a> {
        super::conversation::Conversation {
            http: &self.http,
            host: &repo.host,
            url: self.project_api(
                &repo.full_name(),
                &format!("/merge_requests/{number}/notes"),
            ),
            api: super::conversation::Api::Notes,
        }
    }

    async fn pull_request_reviews(
        &self,
        repo: &RepoRef,
        number: u64,
    ) -> Result<Vec<Review>, ApiError> {
        self.pulls_reviews(repo, number).await
    }

    async fn status_checks(
        &self,
        repo: &RepoRef,
        branch: &str,
    ) -> Result<Option<StatusChecks>, ApiError> {
        self.pulls_status_checks(repo, branch).await
    }

    async fn create_pull_request(
        &self,
        repo: &RepoRef,
        new: &NewPullRequest,
    ) -> Result<PullRequest, ApiError> {
        self.pulls_create(repo, new).await
    }

    async fn merge_pull_request(
        &self,
        repo: &RepoRef,
        number: u64,
        style: MergeStyle,
        head_sha: &str,
        delete_branch: bool,
    ) -> Result<(), ApiError> {
        self.pulls_merge(repo, number, style, head_sha, delete_branch)
            .await
    }

    async fn schedule_merge(
        &self,
        repo: &RepoRef,
        number: u64,
        style: MergeStyle,
        head_sha: &str,
        delete_branch: bool,
    ) -> Result<(), ApiError> {
        self.pulls_schedule_merge(repo, number, style, head_sha, delete_branch)
            .await
    }

    async fn cancel_scheduled_merge(&self, repo: &RepoRef, number: u64) -> Result<bool, ApiError> {
        self.pulls_cancel_scheduled_merge(repo, number).await
    }

    async fn cancel_run(&self, repo: &RepoRef, run: &Run) -> Result<(), ApiError> {
        self.ci_cancel(repo, run).await
    }

    async fn rerun(
        &self,
        repo: &RepoRef,
        run: &Run,
        failed_only: bool,
    ) -> Result<Vec<String>, ApiError> {
        self.ci_retry(repo, run, failed_only).await
    }

    async fn dispatch(
        &self,
        repo: &RepoRef,
        workflow: &str,
        git_ref: &str,
        inputs: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<Dispatched, ApiError> {
        self.ci_start(repo, workflow, git_ref, inputs).await
    }

    async fn repo_settings(
        &self,
        repo: &RepoRef,
    ) -> Result<serde_json::Map<String, serde_json::Value>, ApiError> {
        self.settings_repo(repo).await
    }

    async fn branch_rules(&self, repo: &RepoRef) -> Result<Vec<Item>, ApiError> {
        self.settings_rules(repo).await
    }

    async fn webhooks(&self, repo: &RepoRef) -> Result<Vec<Item>, ApiError> {
        self.settings_hooks(repo).await
    }

    async fn apply_setting(&self, repo: &RepoRef, op: &Op) -> Result<Done, ApiError> {
        self.settings_apply(repo, op).await
    }

    async fn test_webhook(&self, repo: &RepoRef, id: u64) -> Result<(), ApiError> {
        self.settings_test_hook(repo, id).await
    }

    async fn webhook_deliveries(
        &self,
        repo: &RepoRef,
        id: u64,
        limit: u32,
    ) -> Result<Vec<Delivery>, ApiError> {
        self.settings_deliveries(repo, id, limit).await
    }
}

//! Pull requests, made with `gh` or a command that takes its arguments.

use std::path::Path;

use anyhow::Context as _;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tokio::process::Command;

use super::repo::output;
use super::{Ci, MergeMethod, PullRequest};

pub(crate) struct Forge<'a> {
    command: &'a [String],
    /// Where the command runs. Never the workspace, which the agent writes.
    checkout: &'a Path,
    repository: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    number: u64,
    url: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Viewed {
    state: String,
    head_ref_oid: String,
    base_ref_name: String,
    #[serde(default)]
    merge_commit: Option<Commit>,
}

#[derive(Deserialize)]
struct Commit {
    oid: String,
}

#[derive(Deserialize)]
struct CheckRun {
    name: String,
    status: String,
    conclusion: Option<String>,
    link: Option<String>,
}

#[derive(Deserialize)]
struct Status {
    context: String,
    state: String,
    link: Option<String>,
}

struct Check {
    name: String,
    stands: Stands,
    link: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Stands {
    Passed,
    Skipped,
    Failed,
    Pending,
}

impl From<CheckRun> for Check {
    fn from(run: CheckRun) -> Self {
        let stands = match (run.status.as_str(), run.conclusion.as_deref()) {
            ("completed", Some("success")) => Stands::Passed,
            ("completed", Some("skipped" | "neutral")) => Stands::Skipped,
            (
                "completed",
                Some(
                    "failure" | "cancelled" | "timed_out" | "action_required" | "startup_failure"
                    | "stale",
                ),
            ) => Stands::Failed,
            _ => Stands::Pending,
        };
        Self {
            name: run.name,
            stands,
            link: run.link.unwrap_or_default(),
        }
    }
}

impl From<Status> for Check {
    fn from(status: Status) -> Self {
        let stands = match status.state.as_str() {
            "success" => Stands::Passed,
            "failure" | "error" => Stands::Failed,
            _ => Stands::Pending,
        };
        Self {
            name: status.context,
            stands,
            link: status.link.unwrap_or_default(),
        }
    }
}

impl<'a> Forge<'a> {
    pub(crate) fn new(command: &'a [String], checkout: &'a Path, remote: &str) -> Self {
        Self {
            command,
            checkout,
            repository: crate::workers::finish::repository_name(remote)
                .unwrap_or_else(|| remote.to_owned()),
        }
    }

    /// The open pull request of `branch`, made if there is none and told
    /// anew if there is one. `head` is the commit pushed to it.
    pub(crate) async fn open(
        &self,
        branch: &str,
        target: &str,
        head: &str,
        title: &str,
        body: &str,
    ) -> anyhow::Result<PullRequest> {
        let listed = self.open_of(branch, target).await?;
        let listed = match listed {
            Some(listed) => {
                let number = listed.number.to_string();
                let mut command = self.command(&["pr", "edit", &number])?;
                command.args(["--title", title, "--body", body]);
                output(command)
                    .await
                    .context("the pull request could not be told anew")?;
                listed
            }
            None => {
                let mut command = self.command(&["pr", "create", "--head", branch])?;
                command.args(["--base", target, "--title", title, "--body", body]);
                output(command)
                    .await
                    .context("the pull request could not be made")?;
                self.open_of(branch, target)
                    .await?
                    .context("the pull request made is not listed")?
            }
        };
        Ok(PullRequest {
            number: listed.number,
            url: listed.url,
            head: head.to_owned(),
        })
    }

    /// How CI stands on the commit pushed, and never on another.
    pub(crate) async fn ci(
        &self,
        pull: &PullRequest,
        target: &str,
        required: &[String],
    ) -> anyhow::Result<Ci> {
        if self.view(pull.number, target).await?.head_ref_oid != pull.head {
            return Ok(Ci::Pending);
        }
        // A pull request shows the checks of whatever its branch holds when
        // it is asked, so they are asked of the commit itself.
        let mut checks: Vec<Check> = self
            .of_commit::<CheckRun>(
                &pull.head,
                "check-runs",
                ".check_runs[] | {name, status, conclusion, link: .details_url}",
            )
            .await?
            .into_iter()
            .map(Check::from)
            .collect();
        let statuses = self
            .of_commit::<Status>(
                &pull.head,
                "status",
                ".statuses[] | {context, state, link: .target_url}",
            )
            .await?;
        checks.extend(statuses.into_iter().map(Check::from));
        if let Some(check) = checks.iter().find(|c| c.stands == Stands::Failed) {
            return Ok(Ci::Failed {
                name: check.name.clone(),
                log: self.log(check).await,
            });
        }
        let passed = |c: &Check| matches!(c.stands, Stands::Passed | Stands::Skipped);
        let named = |name: &String| {
            let mut of_name = checks.iter().filter(|c| &c.name == name).peekable();
            of_name.peek().is_some() && of_name.all(|c| c.stands == Stands::Passed)
        };
        Ok(
            if checks.iter().any(|c| c.stands == Stands::Passed)
                && checks.iter().all(passed)
                && required.iter().all(named)
            {
                Ci::Passed
            } else {
                Ci::Pending
            },
        )
    }

    /// What the forge's API lists of `commit`, one value to each line `jq`
    /// leaves.
    async fn of_commit<T: DeserializeOwned>(
        &self,
        commit: &str,
        what: &str,
        jq: &str,
    ) -> anyhow::Result<Vec<T>> {
        let (host, path) = self
            .repository
            .split_once('/')
            .context("the repository of the forge has no name")?;
        let asked = format!("repos/{path}/commits/{commit}/{what}?per_page=100");
        let mut command = self.program(&["api", "--paginate", &asked, "--jq", jq])?;
        if !host.is_empty() {
            command.args(["--hostname", host]);
        }
        let told = output(command).await.context("CI could not be asked")?;
        serde_json::Deserializer::from_str(&told)
            .into_iter()
            .collect::<Result<_, _>>()
            .context("CI could not be read")
    }

    /// Whether the commit pushed is merged.
    pub(crate) async fn merged(&self, pull: &PullRequest, target: &str) -> anyhow::Result<bool> {
        let viewed = self.view(pull.number, target).await?;
        if viewed.state != "MERGED" {
            return Ok(false);
        }
        anyhow::ensure!(
            viewed.head_ref_oid == pull.head,
            "the pull request was merged holding another commit than the one pushed"
        );
        Ok(true)
    }

    /// The commit the pull request was merged as.
    pub(crate) async fn merge_commit(
        &self,
        pull: &PullRequest,
        target: &str,
    ) -> anyhow::Result<String> {
        let viewed = self.view(pull.number, target).await?;
        anyhow::ensure!(
            viewed.state == "MERGED" && viewed.head_ref_oid == pull.head,
            "the pull request is not merged holding the commit pushed"
        );
        viewed
            .merge_commit
            .map(|commit| commit.oid)
            .context("the forge names no commit the pull request was merged as")
    }

    pub(crate) async fn merge(
        &self,
        pull: &PullRequest,
        target: &str,
        method: MergeMethod,
    ) -> anyhow::Result<()> {
        // The forge takes no branch to hold the merge to, so it is looked at
        // right before.
        self.view(pull.number, target).await?;
        let number = pull.number.to_string();
        let mut command = self.command(&["pr", "merge", &number])?;
        let how = match method {
            MergeMethod::Merge => "--merge",
            MergeMethod::Squash => "--squash",
            MergeMethod::Rebase => "--rebase",
        };
        command.args([how, "--match-head-commit", &pull.head]);
        output(command).await?;
        Ok(())
    }

    async fn open_of(&self, branch: &str, target: &str) -> anyhow::Result<Option<Listed>> {
        let mut command = self.command(&["pr", "list", "--head", branch])?;
        command.args(["--base", target, "--state", "open", "--json", "number,url"]);
        let listed: Vec<Listed> = serde_json::from_str(&output(command).await?)
            .context("the pull requests could not be read")?;
        Ok(listed.into_iter().next())
    }

    /// The pull request, refused when it is no longer aimed at `target`.
    async fn view(&self, number: u64, target: &str) -> anyhow::Result<Viewed> {
        let number = number.to_string();
        let mut command = self.command(&["pr", "view", &number])?;
        command.args(["--json", "state,headRefOid,baseRefName,mergeCommit"]);
        let viewed: Viewed = serde_json::from_str(&output(command).await?)
            .context("the pull request could not be read")?;
        anyhow::ensure!(
            viewed.base_ref_name == target,
            "the pull request is aimed at {}, not at {target}",
            viewed.base_ref_name
        );
        Ok(viewed)
    }

    /// What a failed check wrote, as far as the forge tells.
    async fn log(&self, check: &Check) -> String {
        let run = check
            .link
            .split_once("/actions/runs/")
            .map(|(_, rest)| rest.split('/').next().unwrap_or_default());
        let told = match run {
            Some(run) => match self.command(&["run", "view", run, "--log-failed"]) {
                Ok(command) => output(command).await.ok(),
                Err(_) => None,
            },
            None => None,
        };
        told.filter(|log| !log.trim().is_empty())
            .unwrap_or_else(|| format!("No log could be read: {}", check.link))
    }

    fn command(&self, args: &[&str]) -> anyhow::Result<Command> {
        let mut command = self.program(args)?;
        command.args(["--repo", &self.repository]);
        Ok(command)
    }

    fn program(&self, args: &[&str]) -> anyhow::Result<Command> {
        let (program, leading) = self
            .command
            .split_first()
            .context("no command for pull requests is set")?;
        let mut command = Command::new(program);
        command.args(leading).args(args).current_dir(self.checkout);
        Ok(command)
    }
}

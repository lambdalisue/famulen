use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use serde_json::json;

use crate::evolve::{Distiller, Draft, Judge};
use crate::store::{Episode, Lesson};

/// A model behind a shell command: the prompt goes to its standard input and
/// the answer is read from its standard output, such as `claude -p`.
pub struct CommandModel {
    command: String,
}

impl CommandModel {
    pub fn new(command: impl Into<String>) -> Self {
        Self {
            command: command.into(),
        }
    }

    fn ask<T: for<'de> Deserialize<'de>>(&self, prompt: &str) -> Result<T> {
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(&self.command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("start the model command {:?}", self.command))?;
        let mut stdin = child.stdin.take().expect("stdin is piped");
        let prompt = prompt.to_owned();
        // Written from another thread so a command that answers before it has
        // read everything cannot block on a full pipe.
        let writer = std::thread::spawn(move || stdin.write_all(prompt.as_bytes()));
        let out = child.wait_with_output()?;
        // A command may answer without reading its input; that is not an error.
        let _ = writer.join();
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            bail!(
                "the model command exited with {}: {}",
                out.status,
                tail(stderr.trim(), 500)
            );
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        // Models wrap JSON in prose or code fences; take the outermost object.
        let (Some(start), Some(end)) = (stdout.find('{'), stdout.rfind('}')) else {
            bail!(
                "the model answered without JSON: {}",
                tail(stdout.trim(), 500)
            );
        };
        serde_json::from_str(&stdout[start..=end])
            .map_err(|e| anyhow!("the model answered with JSON of another shape: {e}"))
    }
}

fn tail(s: &str, n: usize) -> String {
    let count = s.chars().count();
    s.chars().skip(count.saturating_sub(n)).collect()
}

fn episode_json(e: &Episode) -> String {
    json!({
        "id": e.id,
        "situation": e.situation,
        "decision": e.decision,
        "result": e.result,
        "outcome": e.verdict,
        "note": e.note,
    })
    .to_string()
}

#[derive(Deserialize)]
struct Drafts {
    lessons: Vec<DraftJson>,
}

#[derive(Deserialize)]
struct DraftJson {
    text: String,
    #[serde(default)]
    evidence: Vec<String>,
    #[serde(default)]
    replaces: Vec<String>,
}

#[derive(Deserialize)]
struct Score {
    score: f64,
}

const DISTILL: &str = "TASK: distill
You keep the lessons an assistant reads before it decides something for its owner.
Below are the active lessons and past episodes: the situation, what was decided, what came of it, and the outcome (success, failure, or corrected by the owner, with a note on what was wanted).
Write lessons that would have led to the decisions that went well and away from those that failed or were corrected.
- A lesson is one or two sentences: general enough to apply to new situations, specific enough to act on.
- Only propose a lesson that at least two episodes back; list their ids as evidence.
- If a lesson should take the place of active lessons (duplicates, or a better wording), list their ids as replaces.
- Do not repeat an active lesson. Propose nothing rather than a weak lesson.
Answer with JSON only: {\"lessons\":[{\"text\":\"...\",\"evidence\":[\"<episode id>\"],\"replaces\":[\"<lesson id>\"]}]}
";

const JUDGE: &str = "TASK: judge
An assistant is about to decide in the situation of the episode below, with the lessons in front of it. The episode also tells what was decided then and how it turned out.
Score how far following the lessons leads to the decision that turned out well, or away from one that failed or was corrected (the note says what was wanted):
1 = all the way, 0 = no effect, -1 = toward the bad decision. Values in between are fine.
Answer with JSON only: {\"score\": <number from -1 to 1>}
";

impl Distiller for CommandModel {
    fn distill(&self, episodes: &[Episode], lessons: &[Lesson]) -> Result<Vec<Draft>> {
        let mut prompt = String::from(DISTILL);
        prompt.push_str("\nACTIVE LESSONS:\n");
        for l in lessons {
            prompt.push_str(&json!({"id": l.id, "text": l.body}).to_string());
            prompt.push('\n');
        }
        prompt.push_str("\nEPISODES:\n");
        for e in episodes {
            prompt.push_str(&episode_json(e));
            prompt.push('\n');
        }
        let drafts: Drafts = self.ask(&prompt)?;
        Ok(drafts
            .lessons
            .into_iter()
            .map(|d| Draft {
                body: d.text,
                evidence: d.evidence,
                replaces: d.replaces,
            })
            .collect())
    }
}

impl Judge for CommandModel {
    fn judge(&self, lessons: &[&str], episode: &Episode) -> Result<f64> {
        let mut prompt = String::from(JUDGE);
        prompt.push_str("\nLESSONS:\n");
        for l in lessons {
            prompt.push_str("- ");
            prompt.push_str(l);
            prompt.push('\n');
        }
        prompt.push_str("\nEPISODE:\n");
        prompt.push_str(&episode_json(episode));
        prompt.push('\n');
        Ok(self.ask::<Score>(&prompt)?.score)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_may_be_wrapped_in_prose() {
        let m = CommandModel::new("echo 'Sure: ```json'; echo '{\"score\": 0.5}'; echo '```'");
        let s: Score = m.ask("x").unwrap();
        assert_eq!(s.score, 0.5);
    }

    #[test]
    fn the_prompt_arrives_on_standard_input() {
        let m = CommandModel::new("printf '{\"score\": %s}' \"$(wc -c | tr -d ' ')\"");
        let s: Score = m.ask("12345").unwrap();
        assert_eq!(s.score, 5.0);
    }

    #[test]
    fn an_answer_without_json_is_an_error() {
        let m = CommandModel::new("echo no");
        assert!(m.ask::<Score>("x").is_err());
    }
}

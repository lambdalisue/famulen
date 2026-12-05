//! A memory an LLM is taught as a tool: it records what happened, recalls
//! lessons and past examples for a situation, and evolves the lessons at
//! night by replaying them on recorded episodes.

pub mod cli;
mod evolve;
mod model;
mod search;
mod store;

pub use evolve::{Action, Change, Config, Distiller, Draft, Judge, Report, evolve};
pub use model::CommandModel;
pub use search::{Fts5, Retriever};
pub use store::{Episode, Example, Lesson, Limits, Recall, Recalled, Store, Verdict, Version};

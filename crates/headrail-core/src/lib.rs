//! All git and review logic for Headrail. This crate has no user interface.
//!
//! Every repo action goes through the installed `git` program (see [`git`]).
//! Headrail never edits files inside `.git` itself.

pub mod agents;
pub mod branch;
pub mod clone;
pub mod commit;
pub mod conflict;
pub mod diff;
pub mod discard;
pub mod error;
pub mod files;
pub mod fix;
pub mod git;
pub mod github;
pub mod graph;
pub mod history;
pub mod markdown;
pub mod memory;
pub mod object;
pub mod parallel;
pub mod path;
pub mod pictures;
pub mod plan;
pub mod repo;
pub mod review;
pub mod rewrite;
pub mod snapshot;
pub mod stash;
pub mod status;
pub mod sync;
pub mod trouble;
pub mod warnings;
pub mod watch;

pub use error::{Error, Kind, Result};
pub use git::{Cancel, Git};
pub use path::RepoPath;
pub use repo::Repo;

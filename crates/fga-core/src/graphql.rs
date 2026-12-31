use crate::forgejo;
use async_graphql::{EmptySubscription, ErrorExtensions, Schema};
mod budget;
mod checks;
mod connections;
mod cost;
mod failures;
mod git;
mod issue_timeline;
mod issues;
mod merge;
mod mutation_inputs;
mod mutations;
mod order;
mod pulls;
mod query;
mod search;
mod threads;
mod timeline;
mod types;
mod unserved;
use checks::*;
use connections::*;
pub use failures::FAILED_FIELD;
use git::*;
use issue_timeline::*;
use issues::*;
use mutation_inputs::*;
pub use mutations::Mutation;
use pulls::*;
pub use query::{Query, Repository, SearchResultItem};
use threads::*;
use timeline::*;
pub use types::*;
pub use unserved::{NullUnserved, WARNINGS};

pub type GithubSchema = Schema<Query, Mutation, EmptySubscription>;

/// The most fields one document may select, counting each alias and each use of a fragment. A
/// document that repeats a large field under many aliases builds a response many times the size
/// of what it reads from Forgejo. The largest real document the repo holds selects 1,002: T3
/// Code's lookup of 50 head branches in one document, each under its own alias. gh's largest,
/// `pr list` with every `--json` field, selects 221. `graphql::tests` checks every one stays
/// under half of this.
pub const MAX_COMPLEXITY: usize = 2_500;

/// The deepest one document may nest. gh's documents and the standard introspection query reach
/// 13.
pub const MAX_DEPTH: usize = 20;

/// The most one response's data and field errors may come to as JSON, counting each object entry
/// and list item at more than its JSON takes (the `budget` module says how). fga-server bounds
/// validation errors, which come first. One upstream response may be as large
/// (`forgejo::MAX_RESPONSE_BYTES`); real documents build far less. The response's values, held
/// once and then written out, take a few times this in memory at most.
pub const MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;

pub fn schema() -> GithubSchema {
    builder()
        // First of the field hooks, so it holds every field's result in place.
        .extension(order::DocumentOrder)
        .extension(budget::OutputBudget(MAX_OUTPUT_BYTES))
        .extension(failures::NameFailures)
        .finish()
}

fn builder() -> async_graphql::SchemaBuilder<Query, Mutation, EmptySubscription> {
    Schema::build(Query, Mutation, EmptySubscription)
        // No field returns one; clients spread fragments on it.
        .register_output_type::<Reactable>()
        .data(crate::map::WipPrefixes::default())
        .limit_complexity(MAX_COMPLEXITY)
        .limit_depth(MAX_DEPTH)
        .extension(cost::DocumentCost)
        .extension(merge::MergeMutationFields)
        .extension(unserved::UnservedFields)
}

#[cfg(test)]
mod tests;

pub fn error(error: forgejo::Error) -> async_graphql::Error {
    let kind = match error {
        forgejo::Error::Unauthorized => "UNAUTHORIZED",
        forgejo::Error::NotFound => "NOT_FOUND",
        forgejo::Error::Forbidden | forgejo::Error::MissingScope(_) => "FORBIDDEN",
        forgejo::Error::Timeout | forgejo::Error::Upstream | forgejo::Error::TooLarge => "INTERNAL",
    };
    async_graphql::Error::new(error.to_string())
        .extend_with(|_, extensions| extensions.set("type", kind))
}

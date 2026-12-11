//! Each object's keys in the order the document selects them, as GitHub writes them and the
//! GraphQL specification asks. gh's `--paginate` depends on it: it takes its next cursor from
//! the first `pageInfo` in the body.
//!
//! async-graphql collects an object's fields in that order, `@skip`, `@include` and type
//! conditions applied, and starts resolving them in it. It resolves siblings together, though,
//! and adds each to the object as it finishes, so a field that waits on Forgejo lands after one
//! selected below it. This extension holds each field's result until the sibling started before
//! it has finished, so they finish, and land, in the order they started. Their work still runs
//! together: a field waits only once its own work is done.
//!
//! It relies on two things async-graphql 7.2 does: it starts sibling fields in the order it
//! collected them (`FuturesUnordered` polls new futures first in, first out), and a field's
//! first poll reaches this hook before anything else waits. The tests check the order. One
//! field never reaches a hook: `__typename`, which async-graphql answers at once, so a
//! `__typename` selected after a field still waiting can come before it.
use std::collections::HashMap;
use std::fmt::Write;
use std::sync::{Arc, Mutex};

use async_graphql::extensions::{
    Extension, ExtensionContext, ExtensionFactory, NextResolve, ResolveInfo,
};
use async_graphql::{QueryPathNode, QueryPathSegment, ServerResult, Value};
use tokio::sync::oneshot;

pub(super) struct DocumentOrder;

impl ExtensionFactory for DocumentOrder {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Siblings::default())
    }
}

/// One request's objects, by path: for each, a signal that closes when the last field started
/// in it has finished.
#[derive(Default)]
struct Siblings(Mutex<HashMap<String, oneshot::Receiver<()>>>);

#[async_graphql::async_trait::async_trait]
impl Extension for Siblings {
    async fn resolve(
        &self,
        ctx: &ExtensionContext<'_>,
        info: ResolveInfo<'_>,
        next: NextResolve<'_>,
    ) -> ServerResult<Option<Value>> {
        // Dropped when this field is done, or abandoned, either of which frees the next.
        let (done, finished) = oneshot::channel::<()>();
        let before = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(object(info.path_node), finished);
        let result = next.run(ctx, info).await;
        if let Some(before) = before {
            // Closed, never sent: an error only says the sibling before has finished.
            let _ = before.await;
        }
        drop(done);
        result
    }
}

/// The path of the object `field` belongs to, as a key: its parent's segments.
fn object(field: &QueryPathNode<'_>) -> String {
    let mut segments = Vec::new();
    let mut node = field.parent;
    while let Some(parent) = node {
        segments.push(&parent.segment);
        node = parent.parent;
    }
    let mut key = String::new();
    for segment in segments.iter().rev() {
        match segment {
            // A name has no `[` or `.`, so no two paths share a key.
            QueryPathSegment::Name(name) => {
                let _ = write!(key, ".{name}");
            }
            QueryPathSegment::Index(index) => {
                let _ = write!(key, "[{index}]");
            }
        }
    }
    key
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_graphql::{EmptyMutation, EmptySubscription, Object, Schema, SimpleObject, Union};
    use std::time::Duration;

    /// A field that waits, as one that reads Forgejo does.
    async fn slow() -> i32 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        1
    }

    struct Pr;
    #[Object]
    impl Pr {
        async fn slow(&self) -> i32 {
            slow().await
        }
        async fn fast(&self) -> i32 {
            2
        }
    }

    #[derive(SimpleObject)]
    struct Issue {
        title: i32,
        number: i32,
    }

    #[derive(Union)]
    enum Item {
        Pr(Pr),
        Issue(Issue),
    }

    struct Query;
    #[Object]
    impl Query {
        async fn slow(&self) -> i32 {
            slow().await
        }
        async fn fast(&self) -> i32 {
            2
        }
        async fn fails(&self) -> async_graphql::Result<i32> {
            Err("unavailable".into())
        }
        async fn pr(&self) -> Pr {
            slow().await;
            Pr
        }
        async fn items(&self) -> Vec<Item> {
            vec![
                Item::Pr(Pr),
                Item::Issue(Issue {
                    title: 3,
                    number: 4,
                }),
            ]
        }
    }

    async fn run(ordered: bool, document: &str) -> String {
        let schema = Schema::build(Query, EmptyMutation, EmptySubscription);
        let schema = if ordered {
            schema.extension(DocumentOrder)
        } else {
            schema
        }
        .finish();
        let response = schema.execute(document).await;
        serde_json::to_string(&response.data).unwrap()
    }

    #[tokio::test]
    async fn a_slow_field_keeps_its_place() {
        let document = "{ slow fast }";
        // Without the extension the race shows, so the cases below test something.
        assert_eq!(run(false, document).await, r#"{"fast":2,"slow":1}"#);
        assert_eq!(run(true, document).await, r#"{"slow":1,"fast":2}"#);
        // Nested, in list items, and through aliases.
        assert_eq!(
            run(true, "{ pr { a: slow fast } b: fast }").await,
            r#"{"pr":{"a":1,"fast":2},"b":2}"#
        );
    }

    /// The order is execution's own, so `@skip`, `@include`, type conditions and fields that
    /// fail count as execution counts them (sol-r3#1 to #3 on #416).
    #[tokio::test]
    async fn the_order_is_the_one_execution_collected() {
        for (document, expected) in [
            (
                "{ fast @skip(if: true) slow fast }",
                r#"{"slow":1,"fast":2}"#,
            ),
            // async-graphql 7.2 reads an omitted variable's default as false here and drops
            // `slow`; whatever it keeps keeps its place.
            (
                "query($s: Boolean! = true) { fast @include(if: $s) slow fast }",
                r#"{"slow":1,"fast":2}"#,
            ),
            ("{ slow fails fast }", r#"{"slow":1,"fast":2}"#),
            (
                "{ items { ... on Issue { number: title } ... on Pr { slow fast } ... on Issue { title: number } } }",
                r#"{"items":[{"slow":1,"fast":2},{"number":3,"title":4}]}"#,
            ),
            (
                "{ items { ... on Pr { fast: slow slow: fast } } }",
                r#"{"items":[{"fast":1,"slow":2},null]}"#,
            ),
        ] {
            assert_eq!(run(true, document).await, expected, "{document}");
        }
    }

    #[test]
    fn paths_name_their_object() {
        let root = QueryPathNode {
            parent: None,
            segment: QueryPathSegment::Name("items"),
        };
        let item = QueryPathNode {
            parent: Some(&root),
            segment: QueryPathSegment::Index(0),
        };
        let field = QueryPathNode {
            parent: Some(&item),
            segment: QueryPathSegment::Name("slow"),
        };
        assert_eq!(object(&field), ".items[0]");
        assert_eq!(object(&root), "");
    }
}

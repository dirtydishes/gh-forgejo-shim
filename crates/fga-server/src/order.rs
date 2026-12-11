//! A GraphQL response's keys in the order its document selects them, as GitHub writes them and
//! the GraphQL specification asks. async-graphql resolves a query's sibling fields together and
//! adds each to its object as it finishes, so a field that waits on Forgejo can land after one
//! selected below it. gh's `--paginate` takes its next cursor from the first `pageInfo` in the
//! body, so the order decides which connection it pages.
use async_graphql::Value;
use async_graphql::indexmap::IndexMap;
use async_graphql::parser::types::{
    DocumentOperations, ExecutableDocument, OperationDefinition, Selection, SelectionSet,
};
use async_graphql::{Name, parser};

/// Puts each object in `data` into the order `query` selects its keys, for the operation
/// `operation` names (or the document's only one). A document that doesn't parse, or names no
/// such operation, leaves `data` as it is: execution refused it, so `data` is null.
pub fn document_order(query: &str, operation: Option<&str>, data: &mut Value) {
    let Ok(document) = parser::parse_query(query) else {
        return;
    };
    let Some(operation) = selected(&document, operation) else {
        return;
    };
    reorder(&document, &[&operation.selection_set.node], data);
}

fn selected<'a>(
    document: &'a ExecutableDocument,
    name: Option<&str>,
) -> Option<&'a OperationDefinition> {
    match (&document.operations, name) {
        (DocumentOperations::Single(operation), _) => Some(&operation.node),
        (DocumentOperations::Multiple(operations), Some(name)) => {
            operations.get(name).map(|operation| &operation.node)
        }
        (DocumentOperations::Multiple(operations), None) if operations.len() == 1 => {
            operations.values().next().map(|operation| &operation.node)
        }
        _ => None,
    }
}

/// Each response key the selection sets name, in first-selected order, with the selection sets
/// below it: a key selected twice (`a{x} a{y}`, or once more in a fragment) merges both.
type Keys<'a> = Vec<(&'a Name, Vec<&'a SelectionSet>)>;

fn reorder(document: &ExecutableDocument, sets: &[&SelectionSet], value: &mut Value) {
    match value {
        Value::List(items) => {
            // The same selection applies to every item: work out its order once.
            let keys = keys(document, sets);
            for item in items {
                apply(document, sets, &keys, item);
            }
        }
        Value::Object(_) => {
            let keys = keys(document, sets);
            apply(document, sets, &keys, value);
        }
        _ => {}
    }
}

fn apply(document: &ExecutableDocument, sets: &[&SelectionSet], keys: &Keys, value: &mut Value) {
    match value {
        // A list of lists repeats the selection one level down.
        Value::List(_) => reorder(document, sets, value),
        Value::Object(map) => {
            let mut old = std::mem::take(map);
            let mut ordered = IndexMap::with_capacity(old.len());
            for (key, below) in keys {
                if let Some((key, mut child)) = old.shift_remove_entry(*key) {
                    if !below.is_empty() {
                        reorder(document, below, &mut child);
                    }
                    ordered.insert(key, child);
                }
            }
            // Nothing should be left; anything that is keeps its place after the rest.
            ordered.extend(old);
            *map = ordered;
        }
        _ => {}
    }
}

fn keys<'a>(document: &'a ExecutableDocument, sets: &[&'a SelectionSet]) -> Keys<'a> {
    let mut keys = Vec::new();
    let mut spreading = Vec::new();
    for set in sets {
        collect(document, set, &mut keys, &mut spreading);
    }
    keys
}

/// Adds `set`'s response keys to `keys`, expanding fragments where they're spread, as
/// execution's field collection does. Type conditions don't matter here: a key a fragment adds
/// for another type is absent from the object, and absent keys are skipped. `spreading` holds
/// the fragments being expanded, so a cycle, which validation refuses, can't recurse forever.
fn collect<'a>(
    document: &'a ExecutableDocument,
    set: &'a SelectionSet,
    keys: &mut Keys<'a>,
    spreading: &mut Vec<&'a Name>,
) {
    for selection in &set.items {
        match &selection.node {
            Selection::Field(field) => {
                let key = &field.node.response_key().node;
                let below = &field.node.selection_set.node;
                let index = match keys.iter().position(|(known, _)| *known == key) {
                    Some(index) => index,
                    None => {
                        keys.push((key, Vec::new()));
                        keys.len() - 1
                    }
                };
                if !below.items.is_empty() {
                    keys[index].1.push(below);
                }
            }
            Selection::FragmentSpread(spread) => {
                let name = &spread.node.fragment_name.node;
                if spreading.contains(&name) {
                    continue;
                }
                if let Some(fragment) = document.fragments.get(name) {
                    spreading.push(name);
                    collect(document, &fragment.node.selection_set.node, keys, spreading);
                    spreading.pop();
                }
            }
            Selection::InlineFragment(inline) => {
                collect(document, &inline.node.selection_set.node, keys, spreading);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ordered(query: &str, operation: Option<&str>, data: serde_json::Value) -> String {
        let mut value = Value::from_json(data).unwrap();
        document_order(query, operation, &mut value);
        serde_json::to_string(&value).unwrap()
    }

    /// `serde_json` keeps object keys sorted here, so these inputs arrive in the wrong order for
    /// every document below: what comes out is the reorder's work alone.
    #[test]
    fn keys_follow_the_document_through_aliases_lists_and_fragments() {
        let query = "query($c:String){ pr { b:commits{pageInfo{hasNextPage}} comments(after:$c){pageInfo{hasNextPage endCursor} nodes{body ...A}} } }
                     fragment A on Comment { author{login} ... on Comment { id } }";
        let data = json!({"pr": {
            "b": {"pageInfo": {"hasNextPage": true}},
            "comments": {
                "nodes": [{"author": {"login": "x"}, "body": "1", "id": "a"},
                          {"author": {"login": "y"}, "body": "2", "id": "b"}],
                "pageInfo": {"endCursor": "c", "hasNextPage": true}
            }
        }});
        assert_eq!(
            ordered(query, None, data),
            r#"{"pr":{"b":{"pageInfo":{"hasNextPage":true}},"comments":{"pageInfo":{"hasNextPage":true,"endCursor":"c"},"nodes":[{"body":"1","author":{"login":"x"},"id":"a"},{"body":"2","author":{"login":"y"},"id":"b"}]}}}"#
        );
    }

    #[test]
    fn a_key_selected_twice_merges_and_keeps_its_first_place() {
        let query = "{ z { b } a z { a } }";
        let data = json!({"a": 1, "z": {"a": 2, "b": 3}});
        assert_eq!(ordered(query, None, data), r#"{"z":{"b":3,"a":2},"a":1}"#);
    }

    #[test]
    fn the_named_operation_sets_the_order() {
        let query = "query One { b a } query Two { a b }";
        let data = json!({"a": 1, "b": 2});
        assert_eq!(
            ordered(query, Some("One"), data.clone()),
            r#"{"b":2,"a":1}"#
        );
        assert_eq!(
            ordered(query, Some("Two"), data.clone()),
            r#"{"a":1,"b":2}"#
        );
        // No name among several, an unknown name, a cyclic fragment or no document at all
        // leave the data as it came, and nothing loops.
        assert_eq!(ordered(query, None, data.clone()), r#"{"a":1,"b":2}"#);
        assert_eq!(
            ordered(query, Some("Three"), data.clone()),
            r#"{"a":1,"b":2}"#
        );
        assert_eq!(ordered("{", None, data.clone()), r#"{"a":1,"b":2}"#);
        let cyclic = "{ ...F } fragment F on Query { b ...G } fragment G on Query { a ...F }";
        assert_eq!(ordered(cyclic, None, data), r#"{"b":2,"a":1}"#);
    }
}

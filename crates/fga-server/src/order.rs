//! A GraphQL response's keys in the order its document selects them, as GitHub writes them and
//! the GraphQL specification asks. async-graphql collects a query's fields in that order, then
//! resolves siblings together and adds each to its object as it finishes, so a field that waits
//! on Forgejo can land after one selected below it. gh's `--paginate` takes its next cursor from
//! the first `pageInfo` in the body, so the order decides which connection it pages.
//!
//! The reorder repeats the collection: for each object, the response keys its selection sets
//! name, in first-selected order, leaving out a selection `@skip` or `@include` drops and a
//! fragment whose type condition the object's type doesn't meet. The schema gives each field's
//! type. Where it says only an interface or a union, the object's type is the one possible type
//! whose collected keys match the keys the object has; an object no type explains stays as it
//! came.
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use async_graphql::indexmap::IndexMap;
use async_graphql::parser::types::{
    BaseType, DocumentOperations, ExecutableDocument, OperationDefinition, OperationType,
    Selection, SelectionSet, Type, TypeKind, TypeSystemDefinition,
};
use async_graphql::parser::{Positioned, types::Directive};
use async_graphql::{Name, Value, Variables, parser};
use async_graphql_value::Value as InputValue;

/// What the reorder needs from the schema: each type's fields, by the named type they return,
/// and which object types an interface or a union can be.
pub struct Types {
    query: String,
    mutation: String,
    types: HashMap<String, Def>,
}

enum Def {
    Object {
        fields: HashMap<String, String>,
        implements: HashSet<String>,
    },
    /// An interface or a union, which only an object type can be at run time.
    Abstract {
        fields: HashMap<String, String>,
        possible: Vec<String>,
    },
}

impl Types {
    /// Reads the schema's SDL. A schema it can't read leaves every response as it came.
    pub fn from_sdl(sdl: &str) -> Self {
        let mut types = Types {
            query: "Query".into(),
            mutation: "Mutation".into(),
            types: HashMap::new(),
        };
        let Ok(document) = parser::parse_schema(sdl) else {
            return types;
        };
        let named = |ty: &Type| {
            let mut ty = ty;
            loop {
                match &ty.base {
                    BaseType::Named(name) => return name.to_string(),
                    BaseType::List(inner) => ty = inner,
                }
            }
        };
        let fields = |defs: &[Positioned<async_graphql::parser::types::FieldDefinition>]| {
            defs.iter()
                .map(|def| (def.node.name.node.to_string(), named(&def.node.ty.node)))
                .collect::<HashMap<_, _>>()
        };
        let mut interfaces: Vec<(String, HashMap<String, String>)> = Vec::new();
        for definition in &document.definitions {
            match definition {
                TypeSystemDefinition::Schema(schema) => {
                    if let Some(query) = &schema.node.query {
                        types.query = query.node.to_string();
                    }
                    if let Some(mutation) = &schema.node.mutation {
                        types.mutation = mutation.node.to_string();
                    }
                }
                TypeSystemDefinition::Type(definition) => {
                    let name = definition.node.name.node.to_string();
                    match &definition.node.kind {
                        TypeKind::Object(object) => {
                            types.types.insert(
                                name,
                                Def::Object {
                                    fields: fields(&object.fields),
                                    implements: object
                                        .implements
                                        .iter()
                                        .map(|name| name.node.to_string())
                                        .collect(),
                                },
                            );
                        }
                        TypeKind::Interface(interface) => {
                            interfaces.push((name, fields(&interface.fields)));
                        }
                        TypeKind::Union(union) => {
                            types.types.insert(
                                name,
                                Def::Abstract {
                                    fields: HashMap::new(),
                                    possible: union
                                        .members
                                        .iter()
                                        .map(|name| name.node.to_string())
                                        .collect(),
                                },
                            );
                        }
                        _ => {}
                    }
                }
                TypeSystemDefinition::Directive(_) => {}
            }
        }
        for (name, fields) in interfaces {
            let possible = types
                .types
                .iter()
                .filter(|(_, def)| {
                    matches!(def, Def::Object { implements, .. } if implements.contains(&name))
                })
                .map(|(object, _)| object.clone())
                .collect();
            types.types.insert(name, Def::Abstract { fields, possible });
        }
        types
    }

    /// Whether an object of type `object` meets the type condition `condition`.
    fn satisfies(&self, object: &str, condition: &str) -> bool {
        object == condition
            || matches!(self.types.get(object), Some(Def::Object { implements, .. }) if implements.contains(condition))
            || matches!(self.types.get(condition), Some(Def::Abstract { possible, .. }) if possible.iter().any(|p| p == object))
    }

    /// The named type `object`'s field `field` returns.
    fn field(&self, object: &str, field: &str) -> Option<&str> {
        match self.types.get(object)? {
            Def::Object { fields, .. } | Def::Abstract { fields, .. } => {
                fields.get(field).map(String::as_str)
            }
        }
    }
}

/// The schema's [`Types`], read once.
pub fn types(sdl: impl FnOnce() -> String) -> &'static Types {
    static TYPES: OnceLock<Types> = OnceLock::new();
    TYPES.get_or_init(|| Types::from_sdl(&sdl()))
}

/// Puts each object in `data` into the order `query` selects its keys, for the operation
/// `operation` names (or the document's only one). Null `data`, which is what a document
/// execution refused leaves, is never parsed here, so a document the gateway's own checks
/// refused before parsing never reaches the parser.
pub fn document_order(
    types: &Types,
    query: &str,
    operation: Option<&str>,
    variables: &Variables,
    data: &mut Value,
) {
    if matches!(data, Value::Null) {
        return;
    }
    let Ok(document) = parser::parse_query(query) else {
        return;
    };
    let Some(operation) = selected(&document, operation) else {
        return;
    };
    let root = match operation.ty {
        OperationType::Query => &types.query,
        OperationType::Mutation => &types.mutation,
        OperationType::Subscription => return,
    };
    let defaults = operation
        .variable_definitions
        .iter()
        .filter_map(|def| Some((&def.node.name.node, &def.node.default_value.as_ref()?.node)))
        .collect();
    let order = Order {
        types,
        document: &document,
        variables,
        defaults,
    };
    order.reorder(root, &[&operation.selection_set.node], data);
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

/// One response key an object's selection sets name: the field it selects first, and every
/// selection set below it, since a key selected twice (`a{x} a{y}`) merges both.
struct Key<'a> {
    name: &'a Name,
    field: &'a Name,
    below: Vec<&'a SelectionSet>,
}

struct Order<'a> {
    types: &'a Types,
    document: &'a ExecutableDocument,
    variables: &'a Variables,
    defaults: HashMap<&'a Name, &'a Value>,
}

impl<'a> Order<'a> {
    fn reorder(&self, ty: &str, sets: &[&'a SelectionSet], value: &mut Value) {
        match value {
            // Each item gets its own type: a list of an interface can mix them.
            Value::List(items) => {
                for item in items {
                    self.reorder(ty, sets, item);
                }
            }
            Value::Object(map) => {
                let Some((object, keys)) = self.explain(ty, sets, map) else {
                    return;
                };
                let mut old = std::mem::take(map);
                let mut ordered = IndexMap::with_capacity(old.len());
                for key in &keys {
                    if let Some((name, mut child)) = old.shift_remove_entry(key.name) {
                        if let Some(child_type) = self.types.field(&object, key.field)
                            && !key.below.is_empty()
                        {
                            self.reorder(child_type, &key.below, &mut child);
                        }
                        ordered.insert(name, child);
                    }
                }
                // `explain` matched every key, so nothing is left; anything that is stays last.
                ordered.extend(old);
                *map = ordered;
            }
            _ => {}
        }
    }

    /// The object's type, from `ty` and the keys it has, and its keys in collected order.
    /// `None` when the schema doesn't know `ty`, or no possible type, or more than one with
    /// different orders, explains exactly the object's keys.
    fn explain(
        &self,
        ty: &str,
        sets: &[&'a SelectionSet],
        map: &IndexMap<Name, Value>,
    ) -> Option<(String, Vec<Key<'a>>)> {
        let candidates = match self.types.types.get(ty)? {
            Def::Object { .. } => vec![ty.to_string()],
            Def::Abstract { possible, .. } => possible.clone(),
        };
        let mut found: Option<(String, Vec<Key<'a>>)> = None;
        for candidate in candidates {
            let keys = self.keys(&candidate, sets);
            if keys.len() != map.len() || !keys.iter().all(|key| map.contains_key(key.name)) {
                continue;
            }
            match &found {
                None => found = Some((candidate, keys)),
                Some((_, known)) => {
                    let same = known
                        .iter()
                        .map(|key| key.name)
                        .eq(keys.iter().map(|key| key.name));
                    if !same {
                        return None;
                    }
                }
            }
        }
        found
    }

    /// The response keys `sets` name for an object of type `object`, as execution collects
    /// them: in first-selected order, without the selections `@skip` or `@include` drop or the
    /// fragments whose type condition `object` doesn't meet.
    fn keys(&self, object: &str, sets: &[&'a SelectionSet]) -> Vec<Key<'a>> {
        let mut keys = Vec::new();
        let mut spreading = Vec::new();
        for set in sets {
            self.collect(object, set, &mut keys, &mut spreading);
        }
        keys
    }

    /// `spreading` holds the fragments being expanded, so a cycle, which validation refuses,
    /// can't recurse forever.
    fn collect(
        &self,
        object: &str,
        set: &'a SelectionSet,
        keys: &mut Vec<Key<'a>>,
        spreading: &mut Vec<&'a Name>,
    ) {
        for selection in &set.items {
            match &selection.node {
                Selection::Field(field) => {
                    if !self.included(&field.node.directives) {
                        continue;
                    }
                    let name = &field.node.response_key().node;
                    let below = &field.node.selection_set.node;
                    let index = match keys.iter().position(|key| key.name == name) {
                        Some(index) => index,
                        None => {
                            keys.push(Key {
                                name,
                                field: &field.node.name.node,
                                below: Vec::new(),
                            });
                            keys.len() - 1
                        }
                    };
                    if !below.items.is_empty() {
                        keys[index].below.push(below);
                    }
                }
                Selection::FragmentSpread(spread) => {
                    let name = &spread.node.fragment_name.node;
                    if !self.included(&spread.node.directives) || spreading.contains(&name) {
                        continue;
                    }
                    let Some(fragment) = self.document.fragments.get(name) else {
                        continue;
                    };
                    if !self
                        .types
                        .satisfies(object, &fragment.node.type_condition.node.on.node)
                    {
                        continue;
                    }
                    spreading.push(name);
                    self.collect(object, &fragment.node.selection_set.node, keys, spreading);
                    spreading.pop();
                }
                Selection::InlineFragment(inline) => {
                    if !self.included(&inline.node.directives) {
                        continue;
                    }
                    if let Some(condition) = &inline.node.type_condition
                        && !self.types.satisfies(object, &condition.node.on.node)
                    {
                        continue;
                    }
                    self.collect(object, &inline.node.selection_set.node, keys, spreading);
                }
            }
        }
    }

    /// Whether `@skip` and `@include` keep a selection, with their `if` from the request's
    /// variables or the operation's defaults.
    fn included(&self, directives: &[Positioned<Directive>]) -> bool {
        directives.iter().all(|directive| {
            let condition = directive
                .node
                .get_argument("if")
                .and_then(|value| match &value.node {
                    InputValue::Boolean(value) => Some(*value),
                    InputValue::Variable(name) => {
                        match self
                            .variables
                            .get(name)
                            .or(self.defaults.get(name).copied())
                        {
                            Some(Value::Boolean(value)) => Some(*value),
                            _ => None,
                        }
                    }
                    _ => None,
                });
            match directive.node.name.node.as_str() {
                "skip" => condition != Some(true),
                "include" => condition != Some(false),
                _ => true,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SDL: &str = "
        schema { query: Query }
        type Query { pr: PullRequest node: Node nodes: [Node] a: Int b: Int z: Z }
        type Z { a: Int b: Int }
        interface Node { id: ID }
        type PullRequest implements Node {
            id: ID login: String
            comments(after: String): Comments
            b: Comments
        }
        type Issue implements Node { id: ID title: String body: String }
        type Comments { pageInfo: PageInfo nodes: [Comment] }
        type PageInfo { hasNextPage: Boolean endCursor: String }
        type Comment { body: String author: Actor id: ID }
        type Actor { login: String }
    ";

    fn ordered(
        query: &str,
        operation: Option<&str>,
        variables: serde_json::Value,
        data: serde_json::Value,
    ) -> String {
        let types = Types::from_sdl(SDL);
        let mut value = Value::from_json(data).unwrap();
        let variables = Variables::from_json(variables);
        document_order(&types, query, operation, &variables, &mut value);
        serde_json::to_string(&value).unwrap()
    }

    /// `serde_json` keeps object keys sorted here, so these inputs arrive in the wrong order for
    /// every document below: what comes out is the reorder's work alone.
    #[test]
    fn keys_follow_the_document_through_aliases_lists_and_fragments() {
        let query = "query($c:String){ pr { b {pageInfo{hasNextPage}} comments(after:$c){pageInfo{hasNextPage endCursor} nodes{body ...A}} } }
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
            ordered(query, None, json!({}), data),
            r#"{"pr":{"b":{"pageInfo":{"hasNextPage":true}},"comments":{"pageInfo":{"hasNextPage":true,"endCursor":"c"},"nodes":[{"body":"1","author":{"login":"x"},"id":"a"},{"body":"2","author":{"login":"y"},"id":"b"}]}}}"#
        );
    }

    #[test]
    fn a_key_selected_twice_merges_and_keeps_its_first_place() {
        let query = "{ z { b } a z { a } }";
        let data = json!({"a": 1, "z": {"a": 2, "b": 3}});
        assert_eq!(
            ordered(query, None, json!({}), data),
            r#"{"z":{"b":3,"a":2},"a":1}"#
        );
    }

    /// A key's place is its first selection execution keeps: not one `@skip` or `@include`
    /// drops, nor one in a fragment for another type (sol-r2#2 on #416).
    #[test]
    fn a_dropped_selection_or_another_type_s_fragment_sets_no_place() {
        let data = json!({"pr": {"id": "i", "login": "l"}});
        for (query, variables) in [
            ("{ pr { login @skip(if: true) id login } }", json!({})),
            (
                "query($s:Boolean!){ pr { login @skip(if: $s) id login } }",
                json!({"s": true}),
            ),
            (
                "query($s:Boolean! = false){ pr { login @include(if: $s) id login } }",
                json!({}),
            ),
            (
                "{ pr { ... @include(if: false) { login } id login } }",
                json!({}),
            ),
            (
                "{ pr { ... on Issue { login: title } id login } }",
                json!({}),
            ),
            (
                "{ pr { ...I id login } } fragment I on Issue { login: body }",
                json!({}),
            ),
        ] {
            assert_eq!(
                ordered(query, None, variables, data.clone()),
                r#"{"pr":{"id":"i","login":"l"}}"#,
                "{query}"
            );
        }
        // A kept one does set it.
        assert_eq!(
            ordered(
                "{ pr { ... on Node { login: id } id } }",
                None,
                json!({}),
                json!({"pr": {"id": "i", "login": "l"}})
            ),
            r#"{"pr":{"login":"l","id":"i"}}"#
        );
    }

    /// Under an interface, the possible type whose keys match the object's sets the order, item
    /// by item.
    #[test]
    fn an_interface_s_items_take_the_order_of_their_own_type() {
        let query = "{ nodes { ... on Issue { title id } ... on PullRequest { login id } } }";
        let data = json!({"nodes": [{"id": "1", "title": "t"}, {"id": "2", "login": "l"}]});
        assert_eq!(
            ordered(query, None, json!({}), data),
            r#"{"nodes":[{"title":"t","id":"1"},{"login":"l","id":"2"}]}"#
        );
        // Keys no possible type explains leave the object as it came.
        assert_eq!(
            ordered(
                "{ node { id } }",
                None,
                json!({}),
                json!({"node": {"id": "1", "zzz": 1}})
            ),
            r#"{"node":{"id":"1","zzz":1}}"#
        );
    }

    #[test]
    fn the_named_operation_sets_the_order() {
        let query = "query One { b a } query Two { a b }";
        let data = json!({"a": 1, "b": 2});
        assert_eq!(
            ordered(query, Some("One"), json!({}), data.clone()),
            r#"{"b":2,"a":1}"#
        );
        assert_eq!(
            ordered(query, Some("Two"), json!({}), data.clone()),
            r#"{"a":1,"b":2}"#
        );
        // No name among several, an unknown name, a cyclic fragment or no document at all
        // leave the data as it came, and nothing loops.
        assert_eq!(
            ordered(query, None, json!({}), data.clone()),
            r#"{"a":1,"b":2}"#
        );
        assert_eq!(
            ordered(query, Some("Three"), json!({}), data.clone()),
            r#"{"a":1,"b":2}"#
        );
        assert_eq!(
            ordered("{", None, json!({}), data.clone()),
            r#"{"a":1,"b":2}"#
        );
        let cyclic = "{ ...F } fragment F on Query { b ...G } fragment G on Query { a ...F }";
        assert_eq!(ordered(cyclic, None, json!({}), data), r#"{"b":2,"a":1}"#);
    }

    /// Null data, which a refused document leaves, is never parsed: the gateway's nesting check
    /// runs before async-graphql's parser, and this one must not undo it (sol-r2#1 on #416).
    #[test]
    fn null_data_is_left_unparsed() {
        let types = Types::from_sdl(SDL);
        let deep = "{".repeat(200_000);
        let mut data = Value::Null;
        document_order(&types, &deep, None, &Variables::default(), &mut data);
        assert_eq!(data, Value::Null);
    }

    #[test]
    fn the_gateway_s_own_schema_reads() {
        let types = Types::from_sdl(&fga_core::graphql::schema().sdl());
        assert_eq!(types.query, "Query");
        assert!(types.satisfies("PullRequest", "Node"));
        assert!(types.satisfies("Issue", "SearchResultItem"));
        assert_eq!(
            types.field("PullRequest", "comments"),
            Some("IssueCommentConnection")
        );
    }
}

//! Null for a field the gateway doesn't serve, for a client that opts in ([`NullUnserved`]).
//!
//! GraphQL refuses a whole document that names one unknown field. T3 Code ships a new build
//! several times a day and writes its documents for GitHub, so one new field in one of them would
//! blank its pull request panel until the gateway caught up. GitHub's schema says which fields may
//! be null, and a client that reads one has to handle that already, so the gateway answers those
//! with null and says so in the response's `extensions.warnings`.
//!
//! It never makes up a value. A field GitHub always answers (`github-required.txt`) is still
//! refused, and so are an unknown argument and an unknown enum value: dropping either would answer
//! a question the client didn't ask. A fragment on an object type the gateway doesn't serve is
//! dropped, as no object it returns is of that type. One on an unserved interface or union that a
//! served type belongs to (`github-abstract.txt`), such as `Comment`, is refused: it matches objects
//! the gateway returns. A field or type GitHub added after those lists were written reads as null or
//! is dropped too, since nothing says it can't be. An argument GitHub's field doesn't take
//! (`github-nullable.txt`) is refused with its field; those of a newer field, and what is selected
//! under a field that reads as null, aren't checked, as the gateway doesn't know them. A document with a mutation is
//! left as it is: the gateway writes nothing for a document it only partly understands.
//!
//! async-graphql has no field that resolves to null on every type, so an unserved field `x` is
//! rewritten to `__unserved_x: __typename`, which every type answers without a hook or a read, and
//! the response's `__unserved_x` entries become `x: null`.
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

use async_graphql::extensions::{
    Extension, ExtensionContext, ExtensionFactory, NextExecute, NextParseQuery,
};
use async_graphql::parser::Positioned;
use async_graphql::parser::types::{
    DocumentOperations, ExecutableDocument, Field, FragmentDefinition, InlineFragment,
    OperationDefinition, OperationType, Selection, SelectionSet,
};
use async_graphql::registry::{MetaType, MetaTypeName, Registry};
use async_graphql::{Name, Response, ServerResult, Variables};
use async_graphql_value::{ConstValue, Value};

/// Request data that asks for null in place of an unserved field GitHub lets be null.
pub struct NullUnserved;

/// The response extension that names what read as null: a list of objects with a `type` of
/// `UNSERVED` and a `message`, in the shape of GitHub's own `extensions.warnings`.
pub const WARNINGS: &str = "warnings";

/// Marks a rewritten field's response name.
const MARK: &str = "__unserved_";

/// `Type.field` for each field GitHub never answers with null, on the types the gateway serves,
/// less the ones it serves. `scripts/oracle/pin-schema.py` writes it.
static REQUIRED: LazyLock<HashSet<&str>> =
    LazyLock::new(|| names(include_str!("github-required.txt")));

/// The arguments of each field GitHub may answer with null, on the types the gateway serves, less
/// the ones it serves. `scripts/oracle/pin-schema.py` writes it.
static ARGUMENTS: LazyLock<HashMap<&str, Vec<&str>>> = LazyLock::new(|| {
    names(include_str!("github-nullable.txt"))
        .into_iter()
        .map(|line| {
            let mut words = line.split(' ');
            (words.next().unwrap_or_default(), words.collect())
        })
        .collect()
});

/// GitHub's interfaces and unions that a served type belongs to, less the ones the gateway serves.
/// `scripts/oracle/pin-schema.py` writes it.
static ABSTRACT: LazyLock<HashSet<&str>> =
    LazyLock::new(|| names(include_str!("github-abstract.txt")));

fn names(list: &str) -> HashSet<&str> {
    list.lines().filter(|line| !line.starts_with('#')).collect()
}

pub(super) struct UnservedFields;

impl ExtensionFactory for UnservedFields {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Rewritten::default())
    }
}

/// What one request's document named that the gateway doesn't serve, as warnings.
#[derive(Default)]
struct Rewritten(Mutex<Vec<String>>);

#[async_graphql::async_trait::async_trait]
impl Extension for Rewritten {
    async fn parse_query(
        &self,
        ctx: &ExtensionContext<'_>,
        query: &str,
        variables: &Variables,
        next: NextParseQuery<'_>,
    ) -> ServerResult<ExecutableDocument> {
        let mut document = next.run(ctx, query, variables).await?;
        if ctx.data_opt::<NullUnserved>().is_some() && !query.contains(MARK) {
            let unserved = rewrite(&mut document, &ctx.schema_env.registry);
            *self.0.lock().unwrap_or_else(|e| e.into_inner()) = unserved;
        }
        Ok(document)
    }

    async fn execute(
        &self,
        ctx: &ExtensionContext<'_>,
        operation_name: Option<&str>,
        next: NextExecute<'_>,
    ) -> Response {
        let mut response = next.run(ctx, operation_name).await;
        let unserved = std::mem::take(&mut *self.0.lock().unwrap_or_else(|e| e.into_inner()));
        if !unserved.is_empty() {
            nulls(&mut response.data);
            let warnings = unserved.into_iter().map(|message| {
                ConstValue::Object(
                    [("type", "UNSERVED".to_owned()), ("message", message)]
                        .into_iter()
                        .map(|(key, value)| (Name::new(key), ConstValue::String(value)))
                        .collect(),
                )
            });
            response
                .extensions
                .insert(WARNINGS.to_owned(), ConstValue::List(warnings.collect()));
        }
        response
    }
}

/// Turns each marked entry of `value` into a null under the document's own name for it. Where a
/// served field answers under that name too, as two fragments on different types may ask, the
/// served answer stays.
fn nulls(value: &mut ConstValue) {
    match value {
        ConstValue::List(items) => items.iter_mut().for_each(nulls),
        ConstValue::Object(entries) => {
            for (key, mut entry) in std::mem::take(entries) {
                match key.strip_prefix(MARK) {
                    // The stand-in for a selection set that would otherwise be empty.
                    Some("") => {}
                    Some(name) => {
                        entries.entry(Name::new(name)).or_insert(ConstValue::Null);
                    }
                    None => {
                        nulls(&mut entry);
                        entries.insert(key, entry);
                    }
                }
            }
        }
        _ => {}
    }
}

type Fragments = HashMap<Name, Positioned<FragmentDefinition>>;

/// Rewrites `document`'s unserved fields, and returns a warning for each distinct one. It leaves
/// alone whatever validation should refuse.
fn rewrite(document: &mut ExecutableDocument, registry: &Registry) -> Vec<String> {
    let ExecutableDocument {
        operations,
        fragments,
    } = document;
    let mut operations: Vec<&mut OperationDefinition> = match operations {
        DocumentOperations::Single(operation) => vec![&mut operation.node],
        DocumentOperations::Multiple(operations) => {
            operations.values_mut().map(|op| &mut op.node).collect()
        }
    };
    if operations.iter().any(|op| op.ty != OperationType::Query) {
        return Vec::new();
    }
    let before: Vec<Used> = operations.iter().map(|op| used(op, fragments)).collect();

    let mut rewriter = Rewriter {
        registry,
        dropped: fragments
            .iter()
            .filter(|(_, f)| droppable(registry, on_type(f)))
            .map(|(name, _)| name.clone())
            .collect(),
        spread: Vec::new(),
        unserved: BTreeSet::new(),
    };
    for operation in &mut operations {
        rewriter.set(&mut operation.selection_set.node, &registry.query_type);
    }
    // A fragment is read once, and only if something kept spreads it.
    let mut read = HashSet::new();
    while let Some(name) = rewriter.spread.pop() {
        if read.insert(name.clone())
            && let Some(fragment) = fragments.get_mut(&name)
        {
            let on = on_type(fragment).to_owned();
            rewriter.set(&mut fragment.node.selection_set.node, &on);
        }
    }
    if rewriter.unserved.is_empty() {
        return Vec::new();
    }

    // Validation refuses a fragment or variable nothing uses, so those used only by what went go
    // too. One the document never used stays, and is refused as before.
    let after: Vec<Used> = operations.iter().map(|op| used(op, fragments)).collect();
    for ((operation, before), after) in operations.into_iter().zip(&before).zip(&after) {
        operation.variable_definitions.retain(|variable| {
            let name = &variable.node.name.node;
            !before.variables.contains(name) || after.variables.contains(name)
        });
    }
    fragments.retain(|name, _| {
        !before.iter().any(|used| used.fragments.contains(name))
            || after.iter().any(|used| used.fragments.contains(name))
    });
    rewriter.unserved.into_iter().collect()
}

fn on_type(fragment: &Positioned<FragmentDefinition>) -> &str {
    &fragment.node.type_condition.node.on.node
}

/// Whether a fragment on type `name` can match nothing the gateway returns.
fn droppable(registry: &Registry, name: &str) -> bool {
    !registry.types.contains_key(name) && !ABSTRACT.contains(name)
}

struct Rewriter<'a> {
    registry: &'a Registry,
    /// The fragments on a type nothing the gateway returns is of.
    dropped: HashSet<Name>,
    /// Fragments the selections kept so far spread.
    spread: Vec<Name>,
    unserved: BTreeSet<String>,
}

impl Rewriter<'_> {
    /// Rewrites a selection `set` on type `type_name`.
    fn set(&mut self, set: &mut SelectionSet, type_name: &str) {
        let selected = !set.items.is_empty();
        set.items
            .retain_mut(|selection| self.selection(&mut selection.node, type_name));
        if selected && set.items.is_empty() {
            let mut stand_in = Field {
                alias: None,
                name: Positioned::new(Name::new(""), Default::default()),
                arguments: Vec::new(),
                directives: Vec::new(),
                selection_set: Default::default(),
            };
            mark(&mut stand_in);
            set.items.push(Positioned::new(
                Selection::Field(Positioned::new(stand_in, Default::default())),
                Default::default(),
            ));
        }
    }

    /// Whether to keep `selection`, rewritten.
    fn selection(&mut self, selection: &mut Selection, type_name: &str) -> bool {
        match selection {
            Selection::Field(field) => {
                if self.field(&mut field.node, type_name) {
                    conditional(selection);
                }
                true
            }
            Selection::InlineFragment(inline) => {
                let on = match &inline.node.type_condition {
                    Some(condition) => condition.node.on.node.to_string(),
                    None => type_name.to_owned(),
                };
                if droppable(self.registry, &on) {
                    self.unserved_type(&on);
                    return false;
                }
                self.set(&mut inline.node.selection_set.node, &on);
                true
            }
            Selection::FragmentSpread(spread) => {
                let name = &spread.node.fragment_name.node;
                if self.dropped.contains(name) {
                    self.unserved.insert(format!(
                        "Fragment \"{name}\" is on a type that isn't served; it is left out."
                    ));
                    return false;
                }
                self.spread.push(name.clone());
                true
            }
        }
    }

    fn unserved_type(&mut self, name: &str) {
        self.unserved.insert(format!(
            "Unknown type \"{name}\"; its fragment is left out."
        ));
    }

    /// Rewrites `field` or the selection below it, and returns whether it marked `field` itself.
    fn field(&mut self, field: &mut Field, type_name: &str) -> bool {
        let name = field.name.node.as_str();
        // `__typename` is on every type, and `__schema` and `__type` on the root, though the
        // registry lists none of them.
        if name.starts_with("__") {
            return false;
        }
        let Some(on @ (MetaType::Object { .. } | MetaType::Interface { .. })) =
            self.registry.types.get(type_name)
        else {
            return false;
        };
        if let Some(served) = on.field_by_name(name) {
            let returns = MetaTypeName::concrete_typename(&served.ty);
            self.set(&mut field.selection_set.node, returns);
            return false;
        }
        let key = format!("{type_name}.{name}");
        let known = ARGUMENTS.get(key.as_str());
        let takes = |name: &str| known.is_none_or(|known| known.contains(&name));
        if REQUIRED.contains(key.as_str())
            || !field.arguments.iter().all(|(name, _)| takes(&name.node))
        {
            return false;
        }
        self.unserved.insert(format!(
            "Unknown field \"{name}\" on type \"{type_name}\"; it reads as null."
        ));
        mark(field);
        true
    }
}

/// Moves a marked field's directives to an inline fragment around it, so a field the client's own
/// variables leave out is still left out. Validation skips `__typename`, directives and all, and
/// would call a variable only they use unused.
fn conditional(selection: &mut Selection) {
    let Selection::Field(field) = selection else {
        return;
    };
    let directives = std::mem::take(&mut field.node.directives);
    if directives.is_empty() {
        return;
    }
    let position = field.pos;
    let inner = Positioned::new(Selection::Field(field.clone()), position);
    *selection = Selection::InlineFragment(Positioned::new(
        InlineFragment {
            type_condition: None,
            directives,
            selection_set: Positioned::new(SelectionSet { items: vec![inner] }, position),
        },
        position,
    ));
}

/// Rewrites `field` to a marked `__typename`.
fn mark(field: &mut Field) {
    let position = field.name.pos;
    let key = format!("{MARK}{}", field.response_key().node);
    field.alias = Some(Positioned::new(Name::new(key), position));
    field.name = Positioned::new(Name::new("__typename"), position);
    field.arguments.clear();
    field.selection_set.node.items.clear();
}

/// The fragments and variables one operation uses, at any depth.
#[derive(Default)]
struct Used {
    fragments: HashSet<Name>,
    variables: HashSet<Name>,
}

fn used(operation: &OperationDefinition, fragments: &Fragments) -> Used {
    let mut used = Used::default();
    used.directives(&operation.directives);
    let mut sets = vec![&operation.selection_set.node];
    while let Some(set) = sets.pop() {
        for selection in &set.items {
            match &selection.node {
                Selection::Field(field) => {
                    let field = &field.node;
                    for (_, value) in &field.arguments {
                        used.value(&value.node);
                    }
                    used.directives(&field.directives);
                    sets.push(&field.selection_set.node);
                }
                Selection::InlineFragment(inline) => {
                    used.directives(&inline.node.directives);
                    sets.push(&inline.node.selection_set.node);
                }
                Selection::FragmentSpread(spread) => {
                    used.directives(&spread.node.directives);
                    let name = &spread.node.fragment_name.node;
                    if let Some(fragment) = fragments.get(name)
                        && used.fragments.insert(name.clone())
                    {
                        used.directives(&fragment.node.directives);
                        sets.push(&fragment.node.selection_set.node);
                    }
                }
            }
        }
    }
    used
}

impl Used {
    fn directives(&mut self, directives: &[Positioned<async_graphql::parser::types::Directive>]) {
        for directive in directives {
            for (_, value) in &directive.node.arguments {
                self.value(&value.node);
            }
        }
    }

    fn value(&mut self, value: &Value) {
        match value {
            Value::Variable(name) => {
                self.variables.insert(name.clone());
            }
            Value::List(items) => items.iter().for_each(|item| self.value(item)),
            Value::Object(entries) => entries.values().for_each(|entry| self.value(entry)),
            _ => {}
        }
    }
}

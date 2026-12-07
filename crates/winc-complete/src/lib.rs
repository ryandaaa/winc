//! Completion that needs no language server.
//!
//! - [`snippet`]: snippet templates with tab stops (`$1`, `${1:default}`, `$0`), built-in Java
//!   snippets and user snippet files in the VS Code format.
//! - [`java`]: Java completion. Types and members of the JDK and of jars come straight from their
//!   class files (`rt.jar` on JDK 8, `jmods` or `ct.sym` on later releases); the project's own
//!   classes come from a light parse of its sources. Types of locals, fields and calls are worked
//!   out from declarations, so `list.` lists the methods of `List<String>` with `E` replaced.
//!
//! Everything here is plain data in, plain data out; the editor wires it to its completion list.

pub mod java;
pub mod snippet;

/// One completion candidate.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// Name shown in the list.
    pub label: String,
    /// Text shown right after the name, such as a parameter list.
    pub suffix: String,
    /// Short text shown on the right, such as a type or a package.
    pub detail: String,
    /// Kind, numbered as the language server protocol's `CompletionItemKind`.
    pub kind: u32,
    /// What to insert in place of the typed prefix.
    pub insert: Insert,
    /// Fully qualified class to import when the item is accepted, if it is not visible yet.
    pub import: Option<String>,
}

/// What an accepted [`Item`] inserts.
#[derive(Debug, Clone, PartialEq)]
pub enum Insert {
    /// Plain text; the caret goes after it.
    Text(String),
    /// A snippet template, expanded with [`snippet::expand`].
    Snippet(String),
}

/// Completion kinds used here, numbered as in the language server protocol.
pub mod kind {
    /// A method.
    pub const METHOD: u32 = 2;
    /// A constructor.
    pub const CONSTRUCTOR: u32 = 4;
    /// A field.
    pub const FIELD: u32 = 5;
    /// A local variable or parameter.
    pub const VARIABLE: u32 = 6;
    /// A class.
    pub const CLASS: u32 = 7;
    /// An interface.
    pub const INTERFACE: u32 = 8;
    /// A package.
    pub const MODULE: u32 = 9;
    /// An enum.
    pub const ENUM: u32 = 13;
    /// A keyword.
    pub const KEYWORD: u32 = 14;
    /// A snippet.
    pub const SNIPPET: u32 = 15;
    /// An enum constant.
    pub const ENUM_MEMBER: u32 = 20;
    /// A constant (`static final` field).
    pub const CONSTANT: u32 = 21;
}

/// Whether `name` matches the typed `query`: a case-insensitive prefix, or the capitals of a camel
/// case name (`AL` for `ArrayList`, `gSN` for `getSimpleName`). An empty query matches everything.
pub fn matches(name: &str, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let lower_name = name.to_lowercase();
    let lower_query = query.to_lowercase();
    if lower_name.starts_with(&lower_query) {
        return true;
    }
    humps(name, query)
}

/// Camel hump matching: each query character either continues the current hump or starts at the
/// next capital (or `_`-separated word) of `name`.
fn humps(name: &str, query: &str) -> bool {
    let name: Vec<char> = name.chars().collect();
    let query: Vec<char> = query.chars().collect();
    if query
        .first()
        .map(|c| {
            c.to_lowercase()
                .ne(name.first().copied().unwrap_or(' ').to_lowercase())
        })
        .unwrap_or(true)
    {
        return false;
    }
    fn walk(name: &[char], ni: usize, query: &[char], qi: usize) -> bool {
        if qi == query.len() {
            return true;
        }
        let q = query[qi];
        // Continue inside the current hump.
        if ni < name.len()
            && name[ni].to_lowercase().eq(q.to_lowercase())
            && walk(name, ni + 1, query, qi + 1)
        {
            return true;
        }
        // Jump to a later hump start that matches.
        let mut at = ni;
        while at < name.len() {
            let starts = at > 0
                && (name[at].is_uppercase() && !name[at - 1].is_uppercase()
                    || name[at - 1] == '_' && name[at] != '_'
                    || name[at].is_ascii_digit() && !name[at - 1].is_ascii_digit());
            if starts
                && name[at].to_lowercase().eq(q.to_lowercase())
                && walk(name, at + 1, query, qi + 1)
            {
                return true;
            }
            at += 1;
        }
        false
    }
    walk(&name, 1, &query, 1)
}

/// How well `name` matches `query`, lower is better: exact, case-sensitive prefix, prefix, humps.
pub fn rank(name: &str, query: &str) -> u8 {
    if name == query {
        0
    } else if name.starts_with(query) {
        1
    } else if name.to_lowercase().starts_with(&query.to_lowercase()) {
        2
    } else {
        3
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_prefixes_and_humps() {
        assert!(matches("ArrayList", "arr"));
        assert!(matches("ArrayList", "AL"));
        assert!(matches("ArrayList", "ArL"));
        assert!(matches("getSimpleName", "gSN"));
        assert!(matches("MAX_VALUE", "MV"));
        assert!(!matches("ArrayList", "LA"));
        assert!(!matches("ArrayList", "x"));
        assert!(matches("anything", ""));
    }
}

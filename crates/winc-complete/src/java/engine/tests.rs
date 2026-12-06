use std::sync::OnceLock;

use super::*;
use crate::snippet;

/// The index of this machine's JDK, or `None` (tests that need it then pass trivially).
fn jdk() -> Option<&'static Index> {
    static INDEX: OnceLock<Option<Index>> = OnceLock::new();
    INDEX
        .get_or_init(|| super::super::index::find_jdk().map(|home| Index::build(None, Some(home))))
        .as_ref()
}

/// Completes at the `|` in `src`.
fn at(src: &str, index: &Index) -> Option<Completion> {
    let cursor = src.find('|').unwrap();
    let src = src.replacen('|', "", 1);
    let snippets = snippet::builtin("java");
    complete(
        &Request {
            src: &src,
            cursor,
            snippets: &snippets,
            explicit: false,
        },
        index,
    )
}

fn labels(c: &Option<Completion>) -> Vec<String> {
    c.as_ref()
        .map(|c| c.items.iter().map(|i| i.label.clone()).collect())
        .unwrap_or_default()
}

fn item<'a>(c: &'a Option<Completion>, label: &str) -> &'a Item {
    c.as_ref()
        .unwrap()
        .items
        .iter()
        .find(|i| i.label == label)
        .unwrap_or_else(|| panic!("no {label} in {:?}", labels(c)))
}

#[test]
fn snippets_and_locals_without_a_jdk() {
    let index = Index::default();
    let c = at("class A { void f() { int count = 1; sou| } }", &index);
    let first = &c.as_ref().unwrap().items[0];
    assert_eq!(first.label, "sout");
    assert_eq!(
        first.insert,
        Insert::Snippet("System.out.println($0);".into())
    );
    let c = at("class A { void f() { int count = 1; co| } }", &index);
    assert_eq!(labels(&c)[0], "count");
    let c = at("class A { void f() { psvm| } }", &index);
    assert_eq!(labels(&c)[0], "psvm");
}

#[test]
fn no_completion_in_comments_or_strings() {
    let index = Index::default();
    assert!(at("class A { // sou| \n}", &index).is_none());
    assert!(at("class A { String s = \"sou|\"; }", &index).is_none());
    assert!(at("class A { /* sou| */ }", &index).is_none());
}

#[test]
fn members_of_own_classes() {
    let index = Index::default();
    let src = "class Point { int x; private int y; int len() { return 0; } static Point origin() { return null; } }
class B { void f(Point p) { p.| } }";
    let c = at(src, &index);
    let l = labels(&c);
    assert!(
        l.contains(&"x".to_owned()) && l.contains(&"len".to_owned()),
        "{l:?}"
    );
    assert!(
        !l.contains(&"origin".to_owned()),
        "statics are not listed on instances: {l:?}"
    );
    // Private members of a class in the same file are visible (the same compilation unit).
    assert!(l.contains(&"y".to_owned()));
    assert_eq!(item(&c, "len").insert, Insert::Text("len()".into()));
    let c = at(src.replace("p.|", "Point.|").as_str(), &index);
    assert!(labels(&c).contains(&"origin".to_owned()));
    let c = at("class A { String name; void f() { this.| } }", &index);
    assert!(labels(&c).contains(&"name".to_owned()));
}

#[test]
fn jdk_members_with_generics() {
    let Some(index) = jdk() else { return };
    let c = at(
        "import java.util.*;\nclass A { void f() { List<String> names = new ArrayList<>(); names.| } }",
        index,
    );
    let get = item(&c, "get");
    assert_eq!(get.detail, "String");
    assert_eq!(get.suffix, "(int)");
    assert_eq!(get.insert, Insert::Snippet("get($0)".into()));
    assert!(labels(&c).contains(&"stream".to_owned()));
    assert!(
        labels(&c).contains(&"hashCode".to_owned()),
        "Object's methods come too"
    );

    // Chains: the return type of a call, with type arguments carried.
    let c = at(
        "import java.util.*;\nclass A { Map<String, List<Integer>> m; void f() { m.get(\"k\").get(0).| } }",
        index,
    );
    assert!(
        labels(&c).contains(&"intValue".to_owned()),
        "{:?}",
        labels(&c)
    );

    // `var` and for-each.
    let c = at(
        "class A { void f() { var sb = new StringBuilder(); sb.app| } }",
        index,
    );
    assert!(labels(&c).contains(&"append".to_owned()));
    let c = at(
        "import java.util.List;\nclass A { void f(List<String> xs) { for (String x : xs) { x.toUp| } } }",
        index,
    );
    assert_eq!(labels(&c)[0], "toUpperCase");
    let c = at(
        "import java.util.List;\nclass A { void f(List<String> xs) { for (var x : xs) { x.isE| } } }",
        index,
    );
    assert_eq!(labels(&c)[0], "isEmpty");

    // Statics on a class name, and string literals.
    let c = at("class A { void f() { Math.ma| } }", index);
    assert!(labels(&c).contains(&"max".to_owned()));
    let c = at("class A { void f() { \"x\".len| } }", index);
    assert_eq!(labels(&c)[0], "length");
    let c = at("class A { void f() { System.out.pri| } }", index);
    assert!(labels(&c).contains(&"println".to_owned()));
    let c = at("class A { void f(String[] args) { args.| } }", index);
    assert!(labels(&c).contains(&"length".to_owned()));
}

#[test]
fn jdk_types_imports_and_packages() {
    let Some(index) = jdk() else { return };
    let c = at("class A { void f() { ArrayL| } }", index);
    let list = item(&c, "ArrayList");
    assert_eq!(list.import.as_deref(), Some("java.util.ArrayList"));
    assert_eq!(list.detail, "java.util");
    // Already imported: no import to add.
    let c = at(
        "import java.util.*;\nclass A { void f() { ArrayL| } }",
        index,
    );
    assert_eq!(item(&c, "ArrayList").import, None);
    // java.lang needs none.
    let c = at("class A { void f() { StringBu| } }", index);
    assert_eq!(item(&c, "StringBuilder").import, None);
    // After `new`, constructors with the diamond for generic classes.
    let c = at(
        "import java.util.*;\nclass A { List<String> l = new ArrayL| }",
        index,
    );
    assert_eq!(
        item(&c, "ArrayList").insert,
        Insert::Snippet("ArrayList<>($0)".into())
    );
    // Imports.
    let c = at("import java.ut|", index);
    assert!(labels(&c).contains(&"util".to_owned()));
    let c = at("import java.util.|", index);
    assert!(
        labels(&c).contains(&"HashMap".to_owned()) && labels(&c).contains(&"function".to_owned())
    );
    let c = at("import static java.lang.Math.|", index);
    assert!(labels(&c).contains(&"max".to_owned()));
    // Qualified names in code.
    let c = at("class A { void f() { java.util.| } }", index);
    assert!(labels(&c).contains(&"List".to_owned()));
    // Static imports bring members into scope.
    let c = at(
        "import static java.lang.Math.*;\nclass A { void f() { sqr| } }",
        index,
    );
    assert_eq!(labels(&c)[0], "sqrt");
}

#[test]
fn import_positions() {
    assert_eq!(
        import_edit("package a;\n\nimport x.Y;\n\nclass A {}", "java.util.List"),
        Some((24, "import java.util.List;\n".into()))
    );
    assert_eq!(
        import_edit("package a;\nclass A {}", "java.util.List"),
        Some((11, "\nimport java.util.List;\n".into()))
    );
    assert_eq!(
        import_edit("class A {}", "java.util.List"),
        Some((0, "import java.util.List;\n\n".into()))
    );
    assert_eq!(
        import_edit("import java.util.*;\nclass A {}", "java.util.List"),
        None
    );
    assert_eq!(
        import_edit("import java.util.List;\nclass A {}", "java.util.List"),
        None
    );
}

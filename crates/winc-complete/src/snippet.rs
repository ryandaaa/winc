//! Snippet templates with tab stops.
//!
//! The template syntax is the common subset of `TextMate` and VS Code snippets:
//!
//! - `$1`, `$2`, … are tab stops visited in order with Tab; `$0` is the final caret position (the
//!   end of the snippet when absent). A tab stop that appears more than once is mirrored: typing in
//!   the first occurrence updates the others.
//! - `${1:default}` is a tab stop with default text that is selected when visited; defaults may
//!   contain other tab stops.
//! - `$TM_FILENAME_BASE`, `${TM_FILENAME_BASE}`, `$TM_FILENAME`, `$CLIPBOARD`-like unknown
//!   variables expand to their value or to nothing; `${VAR:default}` falls back to the default.
//! - `\$`, `\}` and `\\` insert the character itself.
//!
//! Snippets come built in (Java) and from user files in the VS Code format: an object whose values
//! have `prefix` (a string or a list), `body` (a string or a list of lines) and `description`.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;

use winc_config::Json;

/// A snippet: the word that triggers it, the template and what it does.
#[derive(Debug, Clone, PartialEq)]
pub struct Snippet {
    /// Word typed before pressing Tab.
    pub prefix: String,
    /// Template, see the module documentation.
    pub body: String,
    /// Short description shown in the completion list.
    pub description: String,
}

/// A template expanded into text and the tab stops in it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Expanded {
    /// Text to insert.
    pub text: String,
    /// Tab stops in visiting order, `$0` last. Each holds the byte ranges of its occurrences in
    /// [`Expanded::text`], the first occurrence first.
    pub stops: Vec<Vec<Range<usize>>>,
}

/// Values for the variables of a template.
#[derive(Debug, Clone, Default)]
pub struct Variables {
    /// File name without directories (`TM_FILENAME`).
    pub file_name: String,
    /// Selected text (`TM_SELECTED_TEXT`).
    pub selected: String,
}

impl Variables {
    fn get(&self, name: &str) -> Option<String> {
        let base = || match self.file_name.rsplit_once('.') {
            Some((base, _)) if !base.is_empty() => base.to_owned(),
            _ => self.file_name.clone(),
        };
        match name {
            "TM_FILENAME" => Some(self.file_name.clone()).filter(|s| !s.is_empty()),
            "TM_FILENAME_BASE" => Some(base()).filter(|s| !s.is_empty()),
            "TM_SELECTED_TEXT" => Some(self.selected.clone()).filter(|s| !s.is_empty()),
            _ => None,
        }
    }
}

/// Expands `body`. Every line after the first gets `indent` in front, and each leading tab of a
/// template line becomes `unit` (one indentation level of the document).
pub fn expand(body: &str, vars: &Variables, indent: &str, unit: &str) -> Expanded {
    let chars: Vec<char> = body.chars().collect();
    let mut out = Builder {
        text: String::new(),
        stops: BTreeMap::new(),
        indent,
        unit,
        line_start: false,
    };
    let mut at = 0;
    parse(&chars, &mut at, &mut out, vars, false);
    let end = out.text.len();
    let mut zero = out.stops.remove(&0);
    let mut stops: Vec<Vec<Range<usize>>> = out.stops.into_values().collect();
    #[allow(clippy::single_range_in_vec_init)]
    stops.push(zero.take().unwrap_or_else(|| vec![end..end]));
    let mut expanded = Expanded {
        text: out.text,
        stops,
    };
    fill_mirrors(&mut expanded);
    expanded
}

/// Copies the text of each tab stop's first occurrence into its other, still empty, occurrences.
fn fill_mirrors(e: &mut Expanded) {
    let mut pending = Vec::new();
    for (g, group) in e.stops.iter().enumerate() {
        let Some(first) = group.first().filter(|r| !r.is_empty()) else {
            continue;
        };
        let text = e.text[first.clone()].to_owned();
        for (i, r) in group.iter().enumerate().skip(1) {
            if r.is_empty() && !(first.start < r.start && r.start < first.end) {
                pending.push((r.start, g, i, text.clone()));
            }
        }
    }
    pending.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    for (pos, g, i, text) in pending {
        e.text.insert_str(pos, &text);
        let len = text.len();
        for (gg, group) in e.stops.iter_mut().enumerate() {
            for (ii, r) in group.iter_mut().enumerate() {
                if (gg, ii) == (g, i) {
                    r.end += len;
                } else if r.start >= pos {
                    r.start += len;
                    r.end += len;
                } else if r.end >= pos {
                    r.end += len;
                }
            }
        }
    }
}

struct Builder<'a> {
    text: String,
    stops: BTreeMap<u32, Vec<Range<usize>>>,
    indent: &'a str,
    unit: &'a str,
    /// Right after a newline: leading tabs become indentation units.
    line_start: bool,
}

impl Builder<'_> {
    fn push(&mut self, c: char) {
        if c == '\n' {
            self.text.push('\n');
            self.text.push_str(self.indent);
            self.line_start = true;
            return;
        }
        if c == '\t' && self.line_start {
            self.text.push_str(self.unit);
            return;
        }
        if c == '\r' {
            return;
        }
        self.line_start = false;
        self.text.push(c);
    }

    fn push_str(&mut self, s: &str) {
        for c in s.chars() {
            self.push(c);
        }
    }
}

/// Parses template characters from `*at` into `out` until the end, or until an unescaped `}` when
/// `nested` (which is consumed).
fn parse(chars: &[char], at: &mut usize, out: &mut Builder, vars: &Variables, nested: bool) {
    while *at < chars.len() {
        let c = chars[*at];
        match c {
            '\\' if *at + 1 < chars.len() && matches!(chars[*at + 1], '$' | '}' | '\\') => {
                out.push(chars[*at + 1]);
                *at += 2;
            }
            '}' if nested => {
                *at += 1;
                return;
            }
            '$' => {
                *at += 1;
                dollar(chars, at, out, vars);
            }
            c => {
                out.push(c);
                *at += 1;
            }
        }
    }
}

/// Handles what follows a `$`.
fn dollar(chars: &[char], at: &mut usize, out: &mut Builder, vars: &Variables) {
    let digits = |at: &mut usize| {
        let start = *at;
        while *at < chars.len() && chars[*at].is_ascii_digit() {
            *at += 1;
        }
        (start < *at).then(|| {
            chars[start..*at]
                .iter()
                .collect::<String>()
                .parse::<u32>()
                .ok()
        })
    };
    let name = |at: &mut usize| {
        let start = *at;
        while *at < chars.len() && (chars[*at].is_ascii_alphanumeric() || chars[*at] == '_') {
            *at += 1;
        }
        chars[start..*at].iter().collect::<String>()
    };
    match chars.get(*at) {
        Some(c) if c.is_ascii_digit() => {
            if let Some(Some(n)) = digits(at) {
                let here = out.text.len();
                out.stops.entry(n).or_default().push(here..here);
            }
        }
        Some('{') => {
            *at += 1;
            if let Some(Some(n)) = chars
                .get(*at)
                .filter(|c| c.is_ascii_digit())
                .and(digits(at))
            {
                let start = out.text.len();
                match chars.get(*at) {
                    Some(':') => {
                        *at += 1;
                        // Reserve the slot first so the outer stop is listed before inner ones
                        // when they share a number order.
                        out.stops.entry(n).or_default();
                        parse(chars, at, out, vars, true);
                    }
                    Some('|') => {
                        // Choice: `${1|a,b|}` inserts the first choice.
                        *at += 1;
                        let mut first = String::new();
                        let mut done = false;
                        while *at < chars.len() {
                            let c = chars[*at];
                            *at += 1;
                            if c == '|' && chars.get(*at) == Some(&'}') {
                                *at += 1;
                                break;
                            }
                            if c == ',' {
                                done = true;
                            } else if !done {
                                first.push(c);
                            }
                        }
                        out.push_str(&first);
                    }
                    _ => skip_to_close(chars, at),
                }
                let end = out.text.len();
                let ranges = out.stops.entry(n).or_default();
                // The occurrence with default text comes first: it is the one edited.
                if end > start && ranges.first().is_some_and(|r| r.is_empty()) {
                    ranges.insert(0, start..end);
                } else {
                    ranges.push(start..end);
                }
            } else {
                let var = name(at);
                let value = vars.get(&var);
                match chars.get(*at) {
                    Some(':') => {
                        *at += 1;
                        match value {
                            Some(value) => {
                                out.push_str(&value);
                                let mut sink = Builder {
                                    text: String::new(),
                                    stops: BTreeMap::new(),
                                    indent: "",
                                    unit: "",
                                    line_start: false,
                                };
                                parse(chars, at, &mut sink, vars, true);
                            }
                            None => parse(chars, at, out, vars, true),
                        }
                    }
                    _ => {
                        out.push_str(&value.unwrap_or_default());
                        skip_to_close(chars, at);
                    }
                }
            }
        }
        Some(c) if c.is_ascii_alphabetic() || *c == '_' => {
            let var = name(at);
            out.push_str(&vars.get(&var).unwrap_or_default());
        }
        _ => out.push('$'),
    }
}

fn skip_to_close(chars: &[char], at: &mut usize) {
    let mut depth = 1;
    while *at < chars.len() {
        match chars[*at] {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    *at += 1;
                    return;
                }
            }
            _ => {}
        }
        *at += 1;
    }
}

/// Reads snippets from a file in the VS Code format. Unreadable or malformed files give none;
/// malformed entries are skipped.
pub fn parse_file(text: &str) -> Vec<Snippet> {
    let Some((json, _)) = Json::parse_jsonc(text) else {
        return Vec::new();
    };
    let Some(map) = json.as_object() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (name, entry) in map {
        let prefixes: Vec<String> = match entry.get("prefix") {
            Some(Json::String(p)) => vec![p.clone()],
            Some(Json::Array(list)) => list
                .iter()
                .filter_map(|p| p.as_str().map(str::to_owned))
                .collect(),
            _ => continue,
        };
        let body = match entry.get("body") {
            Some(Json::String(b)) => b.clone(),
            Some(Json::Array(lines)) => {
                let lines: Vec<&str> = lines.iter().filter_map(Json::as_str).collect();
                lines.join("\n")
            }
            _ => continue,
        };
        let description = entry
            .get("description")
            .and_then(Json::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| name.clone());
        for prefix in prefixes.into_iter().filter(|p| !p.trim().is_empty()) {
            out.push(Snippet {
                prefix,
                body: body.clone(),
                description: description.clone(),
            });
        }
    }
    out
}

/// Snippets for `language` (an id such as `java`): the built-in ones, then those of the user's
/// configuration folder (`snippets/<language>.json`), then those of the project
/// (`<root>/.winc/snippets/<language>.json`). A later snippet with the same prefix replaces an
/// earlier one.
pub fn load(language: &str, user_dir: Option<&Path>, root: Option<&Path>) -> Vec<Snippet> {
    let mut all = builtin(language);
    let file = format!("{language}.json");
    let paths = [
        user_dir.map(|dir| dir.join("snippets").join(&file)),
        root.map(|root| root.join(".winc").join("snippets").join(&file)),
    ];
    for path in paths.into_iter().flatten() {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for snippet in parse_file(&text) {
            all.retain(|s| s.prefix != snippet.prefix);
            all.push(snippet);
        }
    }
    all
}

/// Built-in snippets for `language`.
pub fn builtin(language: &str) -> Vec<Snippet> {
    let table: &[(&str, &str, &str)] = match language {
        "java" => JAVA,
        _ => &[],
    };
    table
        .iter()
        .map(|(prefix, body, description)| Snippet {
            prefix: (*prefix).to_owned(),
            body: (*body).to_owned(),
            description: (*description).to_owned(),
        })
        .collect()
}

/// Built-in Java snippets, named after the IntelliJ live templates people know.
const JAVA: &[(&str, &str, &str)] = &[
    (
        "psvm",
        "public static void main(String[] args) {\n\t$0\n}",
        "main method",
    ),
    (
        "main",
        "public static void main(String[] args) {\n\t$0\n}",
        "main method",
    ),
    ("sout", "System.out.println($0);", "print a line"),
    ("souf", "System.out.printf(\"$1\\n\"$0);", "print formatted"),
    ("serr", "System.err.println($0);", "print a line to stderr"),
    (
        "soutv",
        "System.out.println(\"${1:value} = \" + $1);$0",
        "print a value with its name",
    ),
    (
        "soutm",
        "System.out.println(\"$TM_FILENAME_BASE.${1:method}\");$0",
        "print the class and method",
    ),
    (
        "fori",
        "for (int ${1:i} = 0; $1 < ${2:n}; $1++) {\n\t$0\n}",
        "indexed for loop",
    ),
    (
        "forr",
        "for (int ${1:i} = ${2:n} - 1; $1 >= 0; $1--) {\n\t$0\n}",
        "reverse for loop",
    ),
    (
        "iter",
        "for (${1:Object} ${2:item} : ${3:items}) {\n\t$0\n}",
        "for-each loop",
    ),
    (
        "foreach",
        "for (${1:Object} ${2:item} : ${3:items}) {\n\t$0\n}",
        "for-each loop",
    ),
    (
        "itli",
        "for (int ${1:i} = 0; $1 < ${2:list}.size(); $1++) {\n\t${3:Object} ${4:item} = $2.get($1);\n\t$0\n}",
        "iterate a list by index",
    ),
    (
        "itar",
        "for (int ${1:i} = 0; $1 < ${2:array}.length; $1++) {\n\t${3:Object} ${4:item} = $2[$1];\n\t$0\n}",
        "iterate an array by index",
    ),
    ("whilet", "while (true) {\n\t$0\n}", "endless while loop"),
    ("while", "while (${1:condition}) {\n\t$0\n}", "while loop"),
    (
        "dowhile",
        "do {\n\t$0\n} while (${1:condition});",
        "do-while loop",
    ),
    ("if", "if (${1:condition}) {\n\t$0\n}", "if statement"),
    (
        "ife",
        "if (${1:condition}) {\n\t$2\n} else {\n\t$0\n}",
        "if-else statement",
    ),
    ("ifn", "if (${1:value} == null) {\n\t$0\n}", "if null"),
    ("inn", "if (${1:value} != null) {\n\t$0\n}", "if not null"),
    (
        "switch",
        "switch (${1:value}) {\n\tcase ${2:value}:\n\t\t$0\n\t\tbreak;\n\tdefault:\n\t\tbreak;\n}",
        "switch statement",
    ),
    (
        "try",
        "try {\n\t$1\n} catch (${2:Exception} ${3:e}) {\n\t${0:$3.printStackTrace();}\n}",
        "try-catch",
    ),
    ("tryf", "try {\n\t$1\n} finally {\n\t$0\n}", "try-finally"),
    (
        "tryr",
        "try (${1:AutoCloseable} ${2:resource} = ${3:null}) {\n\t$0\n} catch (${4:Exception} ${5:e}) {\n\t$5.printStackTrace();\n}",
        "try with resources",
    ),
    (
        "thr",
        "throw new ${1:RuntimeException}(${2:\"$3\"});$0",
        "throw an exception",
    ),
    ("psf", "public static final ", "public static final"),
    (
        "psfs",
        "public static final String ${1:NAME} = \"$2\";$0",
        "public static final String",
    ),
    (
        "psfi",
        "public static final int ${1:NAME} = ${2:0};$0",
        "public static final int",
    ),
    ("prsf", "private static final ", "private static final"),
    ("St", "String ", "String"),
    (
        "cls",
        "public class ${1:$TM_FILENAME_BASE} {\n\t$0\n}",
        "public class",
    ),
    (
        "class",
        "public class ${1:$TM_FILENAME_BASE} {\n\t$0\n}",
        "public class",
    ),
    (
        "interface",
        "public interface ${1:$TM_FILENAME_BASE} {\n\t$0\n}",
        "public interface",
    ),
    (
        "enum",
        "public enum ${1:$TM_FILENAME_BASE} {\n\t$0\n}",
        "public enum",
    ),
    (
        "ctor",
        "public ${1:$TM_FILENAME_BASE}($2) {\n\t$0\n}",
        "constructor",
    ),
    (
        "method",
        "${1:public} ${2:void} ${3:name}($4) {\n\t$0\n}",
        "method",
    ),
    (
        "get",
        "public ${1:String} get${2:Name}() {\n\treturn ${3:name};\n}$0",
        "getter",
    ),
    (
        "set",
        "public void set${1:Name}(${2:String} ${3:name}) {\n\tthis.$3 = $3;\n}$0",
        "setter",
    ),
    (
        "toString",
        "@Override\npublic String toString() {\n\treturn \"$TM_FILENAME_BASE{\" + $1 + \"}\";\n}$0",
        "toString method",
    ),
    ("lambda", "(${1:x}) -> ${0:{\\}}", "lambda"),
    (
        "runnable",
        "new Runnable() {\n\t@Override\n\tpublic void run() {\n\t\t$0\n\t}\n}",
        "anonymous Runnable",
    ),
    (
        "thread",
        "new Thread(() -> {\n\t$0\n}).start();",
        "start a thread",
    ),
    (
        "list",
        "List<${1:String}> ${2:list} = new ArrayList<>();$0",
        "new ArrayList",
    ),
    (
        "map",
        "Map<${1:String}, ${2:Object}> ${3:map} = new HashMap<>();$0",
        "new HashMap",
    ),
    (
        "scanner",
        "Scanner ${1:scanner} = new Scanner(System.in);$0",
        "Scanner on standard input",
    ),
    (
        "geti",
        "public static ${1:$TM_FILENAME_BASE} getInstance() {\n\treturn ${2:INSTANCE};\n}$0",
        "singleton getter",
    ),
    (
        "test",
        "@Test\npublic void ${1:test}() {\n\t$0\n}",
        "JUnit test method",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn stops(e: &Expanded) -> Vec<Vec<&str>> {
        e.stops
            .iter()
            .map(|group| group.iter().map(|r| &e.text[r.clone()]).collect())
            .collect()
    }

    #[test]
    fn expands_plain_stops_and_end() {
        let e = expand("System.out.println($0);", &Variables::default(), "", "    ");
        assert_eq!(e.text, "System.out.println();");
        assert_eq!(e.stops, vec![vec![19..19]]);
    }

    #[test]
    fn defaults_mirrors_and_indentation() {
        let e = expand(
            "for (int ${1:i} = 0; $1 < ${2:n}; $1++) {\n\t$0\n}",
            &Variables::default(),
            "  ",
            "    ",
        );
        assert_eq!(e.text, "for (int i = 0; i < n; i++) {\n      \n  }");
        assert_eq!(stops(&e), vec![vec!["i", "i", "i"], vec!["n"], vec![""]]);
        assert_eq!(e.stops[0], vec![9..10, 16..17, 23..24]);
        assert_eq!(e.stops[2][0], 36..36);
    }

    #[test]
    fn variables_escapes_and_choices() {
        let vars = Variables {
            file_name: "Main.java".into(),
            selected: String::new(),
        };
        let e = expand(
            "class ${1:$TM_FILENAME_BASE} \\$x ${2|a,b|} ${NOPE:dflt}",
            &vars,
            "",
            "\t",
        );
        assert_eq!(e.text, "class Main $x a dflt");
        assert_eq!(stops(&e), vec![vec!["Main"], vec!["a"], vec![""]]);
    }

    #[test]
    fn nested_defaults() {
        let e = expand(
            "throw new ${1:E}(${2:\"$3\"});",
            &Variables::default(),
            "",
            "",
        );
        assert_eq!(e.text, "throw new E(\"\");");
        assert_eq!(stops(&e), vec![vec!["E"], vec!["\"\""], vec![""], vec![""]]);
    }

    #[test]
    fn reads_vscode_files() {
        let text = r#"{
            // comment
            "Print": { "prefix": ["pr", "p"], "body": ["a(", "\t$1", ")"], "description": "d" },
            "Bad": { "body": "x" }
        }"#;
        let list = parse_file(text);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].prefix, "pr");
        assert_eq!(list[0].body, "a(\n\t$1\n)");
        assert_eq!(list[1].description, "d");
    }
}

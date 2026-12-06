//! Every class on the class path: where to read it, and its members once read.
//!
//! - The JDK: `jre/lib/rt.jar` (JDK 8 and earlier), `jmods/*.jmod` (JDK 9 and later), or
//!   `lib/ct.sym` when there are no `jmods`.
//! - Jars of the project: those in `lib/` or `libs/` or anywhere under the root, and the
//!   dependencies named in `pom.xml` (from `~/.m2`) or in `build.gradle` (from the Gradle cache).
//! - The project's own `.java` sources.
//!
//! Building walks the disk and reads class headers, so it runs off the interface thread. Members
//! of library classes are read when first asked for and kept.

use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};

use super::classfile;
use super::jar::Jar;
use super::source::{self, FileModel};
use super::ty::{Access, ClassInfo};

/// Project sources read at most (files).
const MAX_SOURCES: usize = 5000;
/// Source files larger than this are skipped (bytes).
const MAX_SOURCE_BYTES: u64 = 1 << 20;
/// Jars found by walking the project at most.
const MAX_JARS: usize = 300;

/// Package prefixes of the JDK that are part of its public API.
const JDK_PACKAGES: &[&str] = &["java/", "javax/", "org/w3c/", "org/xml/", "org/ietf/"];

/// Where a class is read from.
#[derive(Debug, Clone)]
enum Source {
    /// Entry `name` of archive `jar`.
    Jar(usize, String),
    /// Parsed from a project source file.
    Project(Arc<ClassInfo>),
}

/// The classes Java completion knows.
#[derive(Debug, Default)]
pub struct Index {
    jars: Vec<Jar>,
    classes: HashMap<String, Source>,
    by_simple: HashMap<String, Vec<String>>,
    packages: BTreeSet<String>,
    cache: Mutex<HashMap<String, Option<Arc<ClassInfo>>>>,
    /// The JDK used, if one was found.
    pub jdk: Option<PathBuf>,
    /// Project source files read, with the classes each declared.
    files: HashMap<PathBuf, Vec<String>>,
}

impl Index {
    /// Builds the index for the project at `root` (may be absent for a lone file), with the JDK
    /// at `jdk` or one found on this machine.
    pub fn build(root: Option<&Path>, jdk: Option<PathBuf>) -> Index {
        let mut index = Index {
            jdk: jdk.or_else(find_jdk),
            ..Index::default()
        };
        if let Some(home) = index.jdk.clone() {
            index.add_jdk(&home);
        }
        if let Some(root) = root {
            for jar in project_jars(root) {
                index.add_jar(&jar, "", ".class", |_| true);
            }
            index.add_sources(root);
        }
        index
    }

    fn add_jdk(&mut self, home: &Path) {
        for rt in [home.join("jre/lib/rt.jar"), home.join("lib/rt.jar")] {
            if rt.is_file() {
                self.add_jar(&rt, "", ".class", |name| {
                    JDK_PACKAGES.iter().any(|p| name.starts_with(p))
                });
                return;
            }
        }
        let jmods = home.join("jmods");
        if let Ok(entries) = std::fs::read_dir(&jmods) {
            let mut paths: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "jmod"))
                .collect();
            paths.sort();
            if !paths.is_empty() {
                for path in paths {
                    self.add_jar(&path, "classes/", ".class", |name| {
                        JDK_PACKAGES.iter().any(|p| name.starts_with(p))
                    });
                }
                return;
            }
        }
        let ct = home.join("lib/ct.sym");
        if ct.is_file() {
            self.add_ct_sym(&ct);
        }
    }

    /// Adds the classes of archive `path` whose entry names (after `prefix`, before `suffix`)
    /// pass `keep`. Only public classes are listed by simple name, but all can be looked up.
    fn add_jar(&mut self, path: &Path, prefix: &str, suffix: &str, keep: impl Fn(&str) -> bool) {
        let Ok(jar) = Jar::open(path) else { return };
        let index = self.jars.len();
        let mut file = File::open(path).ok();
        let mut found = Vec::new();
        for entry in jar.names() {
            let Some(rest) = entry
                .strip_prefix(prefix)
                .and_then(|r| r.strip_suffix(suffix))
            else {
                continue;
            };
            if !keep(rest)
                || rest.ends_with("module-info")
                || rest.ends_with("package-info")
                || anonymous(rest)
            {
                continue;
            }
            found.push((entry.to_owned(), rest.replace(['/', '$'], ".")));
        }
        for (entry, name) in found {
            let public = file
                .as_mut()
                .and_then(|f| jar.read_with(f, &entry))
                .and_then(|bytes| classfile::header(&bytes))
                .is_some_and(|(_, access)| access & 0x0001 != 0);
            self.insert(name, Source::Jar(index, entry), public);
        }
        self.jars.push(jar);
    }

    /// Adds `ct.sym` (JDK 9 and later without `jmods`): entries are
    /// `<releases>/<module>/<path>.sig`, one per set of releases; the newest is kept.
    fn add_ct_sym(&mut self, path: &Path) {
        let Ok(jar) = Jar::open(path) else { return };
        let index = self.jars.len();
        let mut best: HashMap<String, (char, String)> = HashMap::new();
        for entry in jar.names() {
            let Some(stem) = entry.strip_suffix(".sig") else {
                continue;
            };
            let mut parts = stem.splitn(3, '/');
            let (Some(releases), Some(second), Some(third)) =
                (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let rest = if second.contains('.') {
                third.to_owned()
            } else {
                format!("{second}/{third}")
            };
            if !JDK_PACKAGES.iter().any(|p| rest.starts_with(p)) || anonymous(&rest) {
                continue;
            }
            let newest = releases.chars().max().unwrap_or('0');
            let name = rest.replace(['/', '$'], ".");
            if best.get(&name).is_none_or(|(r, _)| newest > *r) {
                best.insert(name, (newest, entry.to_owned()));
            }
        }
        let mut file = File::open(path).ok();
        for (name, (_, entry)) in best {
            let public = file
                .as_mut()
                .and_then(|f| jar.read_with(f, &entry))
                .and_then(|bytes| classfile::header(&bytes))
                .is_some_and(|(_, access)| access & 0x0001 != 0);
            self.insert(name, Source::Jar(index, entry), public);
        }
        self.jars.push(jar);
    }

    fn insert(&mut self, name: String, source: Source, public: bool) {
        if public {
            let simple = super::ty::simple_name(&name).to_owned();
            let list = self.by_simple.entry(simple).or_default();
            if !list.contains(&name) {
                list.push(name.clone());
            }
        }
        if let Some((pkg, _)) = package_of(&name) {
            let mut p = String::new();
            for part in pkg.split('.') {
                if !p.is_empty() {
                    p.push('.');
                }
                p.push_str(part);
                self.packages.insert(p.clone());
            }
        }
        self.classes.insert(name, source);
    }

    fn add_sources(&mut self, root: &Path) {
        let mut count = 0;
        for entry in ignore::WalkBuilder::new(root).build().flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "java") {
                continue;
            }
            if entry.metadata().is_ok_and(|m| m.len() > MAX_SOURCE_BYTES) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(path) else {
                continue;
            };
            self.update_source(path, &source::parse(&text));
            count += 1;
            if count >= MAX_SOURCES {
                break;
            }
        }
    }

    /// Replaces what source file `path` declares by `model`.
    pub fn update_source(&mut self, path: &Path, model: &FileModel) {
        if let Some(old) = self.files.remove(path) {
            for name in old {
                if matches!(self.classes.get(&name), Some(Source::Project(_))) {
                    self.classes.remove(&name);
                    if let Some(list) = self.by_simple.get_mut(super::ty::simple_name(&name)) {
                        list.retain(|n| *n != name);
                    }
                }
            }
        }
        let mut names = Vec::new();
        for class in &model.classes {
            let public = class.access != Access::Private;
            self.insert(
                class.name.clone(),
                Source::Project(Arc::new(class.clone())),
                public,
            );
            names.push(class.name.clone());
        }
        self.files.insert(path.to_owned(), names);
    }

    /// Whether a class named `name` (fully qualified) exists.
    pub fn has(&self, name: &str) -> bool {
        self.classes.contains_key(name)
    }

    /// Whether `name` is a known package.
    pub fn is_package(&self, name: &str) -> bool {
        self.packages.contains(name)
    }

    /// The class `name` (fully qualified) with its members, reading it on first use.
    pub fn class(&self, name: &str) -> Option<Arc<ClassInfo>> {
        match self.classes.get(name)? {
            Source::Project(info) => Some(Arc::clone(info)),
            Source::Jar(jar, entry) => {
                let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(found) = cache.get(name) {
                    return found.clone();
                }
                let info = self
                    .jars
                    .get(*jar)
                    .and_then(|j| j.read(entry))
                    .and_then(|b| classfile::parse(&b))
                    .map(Arc::new);
                cache.insert(name.to_owned(), info.clone());
                info
            }
        }
    }

    /// Fully qualified names of public classes whose simple name is `simple`.
    pub fn by_simple(&self, simple: &str) -> &[String] {
        self.by_simple.get(simple).map_or(&[], Vec::as_slice)
    }

    /// Every public class: simple name and fully qualified names.
    pub fn simple_names(&self) -> impl Iterator<Item = (&str, &[String])> {
        self.by_simple
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_slice()))
    }

    /// Packages directly inside `parent` (all top-level packages when empty).
    pub fn subpackages(&self, parent: &str) -> Vec<String> {
        let prefix = if parent.is_empty() {
            String::new()
        } else {
            format!("{parent}.")
        };
        self.packages
            .range(prefix.clone()..)
            .take_while(|p| p.starts_with(&prefix))
            .filter(|p| !p[prefix.len()..].contains('.'))
            .cloned()
            .collect()
    }

    /// Fully qualified names of public classes directly in package `package`.
    pub fn classes_in(&self, package: &str) -> Vec<String> {
        self.by_simple
            .values()
            .flatten()
            .filter(|name| {
                package_of(name).is_some_and(|(p, _)| p == package) && !self.is_nested(name)
            })
            .cloned()
            .collect()
    }

    /// Whether `name` names a nested class (its outer name is itself a class).
    pub fn is_nested(&self, name: &str) -> bool {
        name.rsplit_once('.')
            .is_some_and(|(outer, _)| self.classes.contains_key(outer))
    }

    /// Number of classes known.
    pub fn len(&self) -> usize {
        self.classes.len()
    }

    /// Whether no classes are known.
    pub fn is_empty(&self) -> bool {
        self.classes.is_empty()
    }
}

/// Whether a class file path names an anonymous or local class (`Outer$1`, `Outer$1Local`).
fn anonymous(path: &str) -> bool {
    path.split('$')
        .skip(1)
        .any(|part| part.starts_with(|c: char| c.is_ascii_digit()))
}

/// Splits a qualified name into package and class at the first capitalised part. Names without
/// a package give `None`.
fn package_of(name: &str) -> Option<(&str, &str)> {
    let mut at = 0;
    for part in name.split('.') {
        if part.starts_with(|c: char| c.is_uppercase()) {
            return (at > 0).then(|| (&name[..at - 1], &name[at..]));
        }
        at += part.len() + 1;
    }
    name.rsplit_once('.')
}

/// Finds a JDK: `JAVA_HOME`, then the `java` on `PATH`, then the usual install folders.
pub fn find_jdk() -> Option<PathBuf> {
    let usable = |p: &Path| {
        p.join("jre/lib/rt.jar").is_file()
            || p.join("lib/rt.jar").is_file()
            || p.join("jmods").is_dir()
            || p.join("lib/ct.sym").is_file()
    };
    let normalize = |p: PathBuf| -> Option<PathBuf> {
        if usable(&p) {
            return Some(p);
        }
        // A JRE inside a JDK 8: prefer the JDK above it.
        let parent = p.parent()?.to_path_buf();
        usable(&parent).then_some(parent)
    };
    if let Some(home) = std::env::var_os("JAVA_HOME").map(PathBuf::from)
        && let Some(home) = normalize(home)
    {
        return Some(home);
    }
    let exe = if cfg!(windows) { "java.exe" } else { "java" };
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let java = dir.join(exe);
            if !java.is_file() {
                continue;
            }
            let real = winc_config::files::canonicalize(&java).unwrap_or(java);
            if let Some(home) = real.parent().and_then(Path::parent).map(Path::to_path_buf)
                && let Some(home) = normalize(home)
            {
                return Some(home);
            }
        }
    }
    if cfg!(target_os = "macos")
        && let Ok(out) = Command::new("/usr/libexec/java_home").output()
        && out.status.success()
    {
        let home = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
        if let Some(home) = normalize(home) {
            return Some(home);
        }
    }
    let roots: &[&str] = if cfg!(windows) {
        &[
            "C:\\Program Files\\Java",
            "C:\\Program Files\\Eclipse Adoptium",
            "C:\\Program Files\\Zulu",
        ]
    } else if cfg!(target_os = "macos") {
        &["/Library/Java/JavaVirtualMachines"]
    } else {
        &["/usr/lib/jvm"]
    };
    for root in roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        let mut homes: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        homes.sort();
        for home in homes {
            for candidate in [home.join("Contents/Home"), home] {
                if let Some(found) = normalize(candidate) {
                    return Some(found);
                }
            }
        }
    }
    None
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// Jars the project uses.
pub fn project_jars(root: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let push = |p: PathBuf, out: &mut Vec<PathBuf>| {
        if p.is_file() && !out.contains(&p) && out.len() < MAX_JARS {
            out.push(p);
        }
    };
    for dir in ["lib", "libs", "target/dependency", "build/libs"] {
        if let Ok(entries) = std::fs::read_dir(root.join(dir)) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.extension().is_some_and(|e| e == "jar") {
                    push(p, &mut out);
                }
            }
        }
    }
    for entry in ignore::WalkBuilder::new(root).build().flatten() {
        let p = entry.path();
        if p.extension().is_some_and(|e| e == "jar") && !p.to_string_lossy().contains("wrapper") {
            push(p.to_path_buf(), &mut out);
        }
    }
    if let Some(home) = home_dir() {
        if let Ok(pom) = std::fs::read_to_string(root.join("pom.xml")) {
            for jar in maven_jars(&pom, &home.join(".m2/repository")) {
                push(jar, &mut out);
            }
        }
        for name in [
            "build.gradle",
            "build.gradle.kts",
            "app/build.gradle",
            "app/build.gradle.kts",
        ] {
            if let Ok(text) = std::fs::read_to_string(root.join(name)) {
                for jar in gradle_jars(&text, &home.join(".gradle/caches/modules-2/files-2.1")) {
                    push(jar, &mut out);
                }
            }
        }
    }
    out
}

/// The newest version folder in `dir`, by comparing dotted numbers.
fn newest_version(dir: &Path) -> Option<String> {
    let entries = std::fs::read_dir(dir).ok()?;
    entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .max_by(|a, b| winc_config::compare_versions(a, b))
}

/// Jars of the dependencies a `pom.xml` names, found in the local Maven repository `repo`.
pub fn maven_jars(pom: &str, repo: &Path) -> Vec<PathBuf> {
    let Ok(doc) = roxmltree::Document::parse(pom) else {
        return Vec::new();
    };
    let root = doc.root_element();
    let child = |node: roxmltree::Node, name: &str| {
        node.children()
            .find(|c| c.tag_name().name() == name)
            .and_then(|c| c.text())
            .map(|t| t.trim().to_owned())
    };
    let mut props: HashMap<String, String> = HashMap::new();
    if let Some(p) = root
        .children()
        .find(|c| c.tag_name().name() == "properties")
    {
        for prop in p.children().filter(roxmltree::Node::is_element) {
            props.insert(
                prop.tag_name().name().to_owned(),
                prop.text().unwrap_or("").trim().to_owned(),
            );
        }
    }
    if let Some(v) = child(root, "version") {
        props.insert("project.version".into(), v);
    }
    let expand = |s: String| -> String {
        let mut out = s;
        for _ in 0..4 {
            let Some(start) = out.find("${") else { break };
            let Some(end) = out[start..].find('}') else {
                break;
            };
            let key = out[start + 2..start + end].to_owned();
            let value = props.get(&key).cloned().unwrap_or_default();
            out.replace_range(start..start + end + 1, &value);
        }
        out
    };
    let mut out = Vec::new();
    let Some(deps) = root
        .children()
        .find(|c| c.tag_name().name() == "dependencies")
    else {
        return out;
    };
    for dep in deps
        .children()
        .filter(|c| c.tag_name().name() == "dependency")
    {
        let (Some(group), Some(artifact)) = (child(dep, "groupId"), child(dep, "artifactId"))
        else {
            continue;
        };
        let (group, artifact) = (expand(group), expand(artifact));
        let dir = repo.join(group.replace('.', "/")).join(&artifact);
        let version = child(dep, "version")
            .map(expand)
            .filter(|v| !v.is_empty() && dir.join(v).is_dir());
        let Some(version) = version.or_else(|| newest_version(&dir)) else {
            continue;
        };
        out.push(dir.join(&version).join(format!("{artifact}-{version}.jar")));
    }
    out
}

/// Jars of the `group:artifact:version` dependencies a Gradle build names, found in the Gradle
/// cache `cache`.
pub fn gradle_jars(build: &str, cache: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for quoted in build.split(['"', '\'']).skip(1).step_by(2) {
        let parts: Vec<&str> = quoted.split(':').collect();
        if parts.len() < 3
            || parts
                .iter()
                .any(|p| p.is_empty() || p.contains(char::is_whitespace))
        {
            continue;
        }
        let (group, artifact, version) = (parts[0], parts[1], parts[2]);
        let dir = cache.join(group).join(artifact).join(version);
        let Ok(hashes) = std::fs::read_dir(&dir) else {
            continue;
        };
        let file = format!("{artifact}-{version}.jar");
        for hash in hashes.flatten() {
            let jar = hash.path().join(&file);
            if jar.is_file() {
                out.push(jar);
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_split() {
        assert_eq!(
            package_of("java.util.Map.Entry"),
            Some(("java.util", "Map.Entry"))
        );
        assert_eq!(package_of("Foo"), None);
        assert!(anonymous("a/B$1"));
        assert!(!anonymous("a/B$Inner"));
    }

    #[test]
    fn maven_dependencies() {
        let repo = tempfile::tempdir().unwrap();
        let dir = repo.path().join("org/example/lib/1.2");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("lib-1.2.jar"), b"").unwrap();
        let newest = repo.path().join("com/x/other/2.0");
        std::fs::create_dir_all(&newest).unwrap();
        std::fs::create_dir_all(repo.path().join("com/x/other/10.0")).unwrap();
        let pom = r#"<project><properties><lib.version>1.2</lib.version></properties>
            <dependencies>
              <dependency><groupId>org.example</groupId><artifactId>lib</artifactId><version>${lib.version}</version></dependency>
              <dependency><groupId>com.x</groupId><artifactId>other</artifactId></dependency>
            </dependencies></project>"#;
        let jars = maven_jars(pom, repo.path());
        assert_eq!(jars[0], dir.join("lib-1.2.jar"));
        assert_eq!(jars[1], repo.path().join("com/x/other/10.0/other-10.0.jar"));
    }

    /// Reads the JDK of this machine when there is one; skipped otherwise.
    #[test]
    fn reads_the_installed_jdk() {
        let Some(home) = find_jdk() else { return };
        let index = Index::build(None, Some(home));
        assert!(index.len() > 1000, "{} classes", index.len());
        assert!(
            index
                .by_simple("ArrayList")
                .contains(&"java.util.ArrayList".to_owned())
        );
        let list = index.class("java.util.ArrayList").unwrap();
        assert_eq!(list.type_params, ["E"]);
        assert!(list.methods.iter().any(|m| m.name == "add"));
        assert!(index.subpackages("java").contains(&"java.util".to_owned()));
        assert!(
            index
                .classes_in("java.util")
                .contains(&"java.util.HashMap".to_owned())
        );
        assert!(
            !index
                .classes_in("java.util")
                .contains(&"java.util.Map.Entry".to_owned())
        );
        assert!(index.has("java.util.Map.Entry"));
    }
}

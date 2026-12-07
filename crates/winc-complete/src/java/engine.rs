//! Works out what the caret completes in a Java file and lists the candidates.
//!
//! - After `expr.`: the members of the expression's type. The type comes from declarations
//!   (locals, parameters, fields, `var` initializers, for-each elements) and from the return types
//!   of calls, with type arguments carried through (`map.get(k).` on a `Map<String, List<X>>` lists
//!   `List`'s methods). After a class name its static members and nested classes, after a package
//!   name its classes and subpackages.
//! - In an `import`: packages, classes and (for `import static`) static members.
//! - After `new`: classes.
//! - Elsewhere: locals, members of the enclosing classes, static imports, types (classes that are
//!   not imported yet carry the import to add), keywords and snippets.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::index::Index;
use super::lex::{self, Kind, Tok};
use super::source::{self, FileModel, LocalTy};
use super::ty::{Access, ClassInfo, ClassKind, Ctx, Ty, simple_name};
use crate::snippet::Snippet;
use crate::{Insert, Item, kind, matches, rank};

/// Candidates listed at most.
const MAX_ITEMS: usize = 200;
/// Sources longer than this only get snippets and keywords (bytes).
const MAX_SOURCE: usize = 4 << 20;

/// What to complete.
pub struct Request<'a> {
    /// The whole file.
    pub src: &'a str,
    /// Byte offset of the caret.
    pub cursor: usize,
    /// Snippets for Java.
    pub snippets: &'a [Snippet],
    /// Whether the user asked for completion (so an empty prefix lists everything).
    pub explicit: bool,
}

/// The candidates for a request.
#[derive(Debug, Clone, PartialEq)]
pub struct Completion {
    /// Byte offset where the typed prefix starts; accepting replaces from here to the caret.
    pub start: usize,
    /// Candidates, best first.
    pub items: Vec<Item>,
}

/// A value an expression evaluates to.
#[derive(Debug, Clone, PartialEq)]
enum Val {
    /// An instance of a type.
    Value(Ty),
    /// A class named in code: its static members are reachable.
    Static(String),
    /// A package named in code.
    Package(String),
}

/// One link of a `a.b().c` chain.
#[derive(Debug, Clone, PartialEq)]
enum Seg {
    Name(String),
    Call(String, usize),
    This,
    Super,
    Lit(Ty),
    New(usize),
    Cast(usize),
    Paren(usize, usize),
    Index,
}

/// A member found on a type, with the type variable values of the class that declares it.
#[derive(Debug, Clone)]
enum Member {
    Field(super::ty::Field),
    Method(super::ty::Method),
}

struct Found {
    member: Member,
    map: HashMap<String, Ty>,
    owner: Arc<ClassInfo>,
}

struct Env<'a> {
    src: &'a str,
    toks: &'a [Tok],
    index: &'a Index,
    model: &'a FileModel,
    own: HashMap<String, Arc<ClassInfo>>,
    ctx: Arc<Ctx>,
    /// Classes around the caret, innermost first.
    around: Vec<Arc<ClassInfo>>,
    locals: Vec<source::Local>,
    /// Tokens before the prefix.
    before: usize,
}

/// Lists the candidates at the caret, or `None` where nothing should be offered (inside a comment
/// or literal, or with nothing typed unless asked).
pub fn complete(req: &Request, index: &Index) -> Option<Completion> {
    let src = req.src;
    let cursor = floor_boundary(src, req.cursor.min(src.len()));
    let start = prefix_start(src, cursor);
    let prefix = &src[start..cursor];
    if src.len() > MAX_SOURCE {
        let mut items = Vec::new();
        general_words(prefix, req.snippets, &mut items);
        return finish(start, prefix, items);
    }
    let toks = lex::tokens(src);
    let before = toks.iter().take_while(|t| t.end <= start).count();
    if in_comment_or_literal(src, &toks, start, cursor) {
        return None;
    }
    // A number like `1.` is not a member access.
    if prefix.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let model = source::parse_tokens(src, &toks);
    let own: HashMap<String, Arc<ClassInfo>> = model
        .classes
        .iter()
        .map(|c| (c.name.clone(), Arc::new(c.clone())))
        .collect();
    let around = model
        .classes_at(start)
        .into_iter()
        .filter_map(|c| own.get(&c.name).cloned())
        .collect();
    let env = Env {
        src,
        toks: &toks,
        index,
        model: &model,
        ctx: Arc::clone(&model.ctx),
        own,
        around,
        locals: source::locals(src, &toks, before),
        before,
    };
    let mut items = Vec::new();
    let last = before.checked_sub(1).map(|i| toks[i]);
    if let Some(stmt) = env.statement_start()
        && toks.get(stmt).is_some_and(|t| t.text(src) == "import")
    {
        env.import_items(stmt, &mut items);
        return finish(start, prefix, items);
    }
    if toks
        .get(env.statement_start().unwrap_or(0))
        .is_some_and(|t| t.text(src) == "package")
    {
        return None;
    }
    if last.is_some_and(|t| t.is('.')) {
        // `a.b` or `a .b`.
        let val = env.eval(before - 1)?;
        env.member_items(&val, cursor, &mut items);
        return finish(start, prefix, items);
    }
    if prefix.is_empty() && !req.explicit {
        return None;
    }
    if last.is_some_and(|t| t.text(src) == "new" && t.kind == Kind::Ident) {
        env.type_items(prefix, true, &mut items);
        return finish(start, prefix, items);
    }
    if last.is_some_and(|t| t.is('@')) {
        env.type_items(prefix, false, &mut items);
        return finish(start, prefix, items);
    }
    env.general_items(prefix, cursor, req.snippets, &mut items);
    finish(start, prefix, items)
}

/// Filters by the prefix, ranks and caps the list.
fn finish(start: usize, prefix: &str, items: Vec<(u8, Item)>) -> Option<Completion> {
    let mut seen = HashSet::new();
    let mut ranked: Vec<(u8, u8, usize, Item)> = items
        .into_iter()
        .filter(|(_, item)| matches(&item.label, prefix))
        .filter(|(_, item)| {
            seen.insert((
                item.label.clone(),
                item.suffix.clone(),
                item.kind,
                item.import.clone(),
            ))
        })
        .enumerate()
        .map(|(order, (group, item))| {
            let mut group = group;
            // A snippet whose trigger was typed exactly goes first.
            if item.kind == kind::SNIPPET && item.label == prefix {
                group = 0;
            }
            (rank(&item.label, prefix).min(2), group, order, item)
        })
        .collect();
    ranked.sort_by(|a, b| {
        let by_order = a.3.kind == kind::SNIPPET && b.3.kind == kind::SNIPPET;
        a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then_with(|| {
            if by_order {
                // Snippets keep their listed order: the common one of similar triggers first.
                a.2.cmp(&b.2)
            } else {
                a.3.label
                    .len()
                    .cmp(&b.3.label.len())
                    .then(a.3.label.cmp(&b.3.label))
            }
        })
    });
    let items: Vec<Item> = ranked
        .into_iter()
        .take(MAX_ITEMS)
        .map(|(_, _, _, item)| item)
        .collect();
    if items.is_empty() {
        return None;
    }
    Some(Completion { start, items })
}

fn floor_boundary(src: &str, mut at: usize) -> usize {
    while !src.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// Start of the identifier that ends at `cursor`.
fn prefix_start(src: &str, cursor: usize) -> usize {
    let mut start = cursor;
    for (i, c) in src[..cursor].char_indices().rev() {
        if c.is_alphanumeric() || c == '_' || c == '$' {
            start = i;
        } else {
            break;
        }
        if cursor - i > 128 {
            break;
        }
    }
    start
}

fn in_comment_or_literal(src: &str, toks: &[Tok], start: usize, cursor: usize) -> bool {
    let inside = toks.iter().any(|t| {
        if !matches!(t.kind, Kind::Str | Kind::Char) || t.start >= cursor {
            return false;
        }
        let text = &src[t.start..t.end];
        let quote = if t.kind == Kind::Str { '"' } else { '\'' };
        let closed = text.len() >= 2 && text.ends_with(quote);
        cursor < t.end || cursor == t.end && !closed
    });
    if inside {
        return true;
    }
    let gap_start = toks
        .iter()
        .take_while(|t| t.end <= start)
        .last()
        .map_or(0, |t| t.end);
    let gap = &src[gap_start..start];
    gap.contains("//")
        || gap
            .rfind("/*")
            .is_some_and(|open| !gap[open..].contains("*/"))
}

/// Keywords and snippets.
fn general_words(prefix: &str, snippets: &[Snippet], items: &mut Vec<(u8, Item)>) {
    if !prefix.is_empty() {
        for word in lex::KEYWORDS {
            items.push((
                5,
                Item {
                    label: (*word).to_owned(),
                    suffix: String::new(),
                    detail: String::new(),
                    kind: kind::KEYWORD,
                    insert: Insert::Text((*word).to_owned()),
                    import: None,
                },
            ));
        }
    }
    for s in snippets {
        items.push((
            4,
            Item {
                label: s.prefix.clone(),
                suffix: String::new(),
                detail: s.description.clone(),
                kind: kind::SNIPPET,
                insert: Insert::Snippet(s.body.clone()),
                import: None,
            },
        ));
    }
}

fn class_kind(info: Option<&ClassInfo>) -> u32 {
    match info.map(|i| i.kind) {
        Some(ClassKind::Interface | ClassKind::Annotation) => kind::INTERFACE,
        Some(ClassKind::Enum) => kind::ENUM,
        _ => kind::CLASS,
    }
}

impl Env<'_> {
    fn text(&self, i: usize) -> &str {
        self.toks.get(i).map_or("", |t| t.text(self.src))
    }

    fn is(&self, i: usize, c: char) -> bool {
        self.toks.get(i).is_some_and(|t| t.is(c))
    }

    /// Index of the first token of the statement the prefix is in.
    fn statement_start(&self) -> Option<usize> {
        let mut i = self.before;
        while i > 0 {
            if matches!(self.toks[i - 1].kind, Kind::Punct(';' | '{' | '}')) {
                break;
            }
            i -= 1;
        }
        Some(i)
    }

    fn class(&self, name: &str) -> Option<Arc<ClassInfo>> {
        self.own
            .get(name)
            .cloned()
            .or_else(|| self.index.class(name))
    }

    fn has_class(&self, name: &str) -> bool {
        self.own.contains_key(name) || self.index.has(name)
    }

    /// Resolves a class name as written in a file with names `ctx` to a fully qualified name.
    fn resolve_name(&self, name: &str, ctx: &Ctx) -> Option<String> {
        if let Some((first, rest)) = name.split_once('.') {
            if self.has_class(name) {
                return Some(name.to_owned());
            }
            let outer = self.resolve_name(first, ctx)?;
            let full = format!("{outer}.{rest}");
            return self.has_class(&full).then_some(full);
        }
        for (local, full) in &ctx.types {
            if local == name || simple_name(local) == name {
                return Some(full.clone());
            }
        }
        for import in ctx.imports.iter().filter(|i| !i.wildcard && !i.is_static) {
            if simple_name(&import.path) == name {
                return Some(import.path.clone());
            }
        }
        let same = if ctx.package.is_empty() {
            name.to_owned()
        } else {
            format!("{}.{name}", ctx.package)
        };
        if self.has_class(&same) {
            return Some(same);
        }
        for import in ctx.imports.iter().filter(|i| i.wildcard) {
            let full = format!("{}.{name}", import.path);
            if self.has_class(&full) {
                return Some(full);
            }
        }
        let lang = format!("java.lang.{name}");
        if self.index.has(&lang) {
            return Some(lang);
        }
        // Nested classes of the classes around, and of their supertypes.
        for class in &self.around {
            let nested = format!("{}.{name}", class.name);
            if self.has_class(&nested) {
                return Some(nested);
            }
        }
        None
    }

    /// Resolves the class names in `ty`, written in a file with names `ctx` and with type
    /// variables `vars` in scope.
    fn resolve_ty(&self, ty: &Ty, ctx: Option<&Ctx>, vars: &[String]) -> Ty {
        let Some(ctx) = ctx else { return ty.clone() };
        match ty {
            Ty::Class { name, args } => {
                if args.is_empty() && vars.contains(name) {
                    return Ty::Var(name.clone());
                }
                let resolved = self.resolve_name(name, ctx).unwrap_or_else(|| name.clone());
                Ty::Class {
                    name: resolved,
                    args: args
                        .iter()
                        .map(|a| self.resolve_ty(a, Some(ctx), vars))
                        .collect(),
                }
            }
            Ty::Array(inner) => Ty::Array(Box::new(self.resolve_ty(inner, Some(ctx), vars))),
            Ty::Wildcard(Some(b)) => {
                Ty::Wildcard(Some(Box::new(self.resolve_ty(b, Some(ctx), vars))))
            }
            Ty::Super(b) => Ty::Super(Box::new(self.resolve_ty(b, Some(ctx), vars))),
            other => other.clone(),
        }
    }

    /// Variables of the classes around the caret, for resolving types written in them.
    fn around_vars(&self) -> Vec<String> {
        self.around
            .iter()
            .flat_map(|c| c.type_params.clone())
            .collect()
    }

    /// Every member of `ty` and its supertypes, most derived first.
    fn members(&self, ty: &Ty) -> Vec<Found> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let Ty::Class { name, args } = ty.upper() else {
            return out;
        };
        self.walk(&name, &args, &mut seen, &mut out);
        out
    }

    fn walk(&self, name: &str, args: &[Ty], seen: &mut HashSet<String>, out: &mut Vec<Found>) {
        if !seen.insert(name.to_owned()) || seen.len() > 64 {
            return;
        }
        let Some(info) = self.class(name) else { return };
        let ctx = info.ctx.as_deref();
        let vars = &info.type_params;
        let map: HashMap<String, Ty> = if args.len() == vars.len() {
            vars.iter().cloned().zip(args.iter().cloned()).collect()
        } else {
            HashMap::new()
        };
        for f in &info.fields {
            let mut f = f.clone();
            f.ty = self.resolve_ty(&f.ty, ctx, vars);
            out.push(Found {
                member: Member::Field(f),
                map: map.clone(),
                owner: Arc::clone(&info),
            });
        }
        for m in &info.methods {
            let mut m = m.clone();
            if ctx.is_some() {
                m.ret = self.resolve_ty(&m.ret, ctx, vars);
                m.params = m
                    .params
                    .iter()
                    .map(|p| self.resolve_ty(p, ctx, vars))
                    .collect();
            }
            out.push(Found {
                member: Member::Method(m),
                map: map.clone(),
                owner: Arc::clone(&info),
            });
        }
        let mut supers: Vec<Ty> = info
            .superclass
            .iter()
            .chain(&info.interfaces)
            .cloned()
            .collect();
        if info.superclass.is_none() && info.name != "java.lang.Object" {
            supers.push(Ty::object());
        }
        for sup in supers {
            let sup = self.resolve_ty(&sup, ctx, vars).subst(&map);
            if let Ty::Class { name, args } = sup {
                self.walk(&name, &args, seen, out);
            }
        }
    }

    /// Whether code at the caret may use a member of `owner` with `access`.
    fn visible(&self, owner: &ClassInfo, access: Access) -> bool {
        match access {
            Access::Public | Access::Protected => true,
            Access::Package => {
                let pkg = owner.name.rsplit_once('.').map_or("", |(p, _)| p);
                self.own.contains_key(&owner.name)
                    || pkg.starts_with(&self.ctx.package) && !self.ctx.package.is_empty()
            }
            Access::Private => self.own.contains_key(&owner.name),
        }
    }

    /// The type of local, field or parameter `name` visible at the caret.
    fn name_type(&self, name: &str) -> Option<Ty> {
        if let Some(local) = self.locals.iter().rev().find(|l| l.name == name) {
            return match &local.ty {
                LocalTy::Known(ty) => {
                    Some(self.resolve_ty(ty, Some(&self.ctx), &self.around_vars()))
                }
                LocalTy::Init(a, b) => match self.eval_range(*a, *b)? {
                    Val::Value(ty) => Some(ty),
                    _ => None,
                },
                LocalTy::Each(a, b) => match self.eval_range(*a, *b)? {
                    Val::Value(ty) => self.element_type(&ty),
                    _ => None,
                },
                LocalTy::Unknown => None,
            };
        }
        for class in &self.around {
            let this = self.this_type(class);
            for found in self.members(&this) {
                if let Member::Field(f) = &found.member
                    && f.name == name
                {
                    return Some(f.ty.subst(&found.map).upper());
                }
            }
        }
        // `import static a.B.name` or `a.B.*`.
        for import in self.ctx.imports.iter().filter(|i| i.is_static) {
            let (class, member) = if import.wildcard {
                (import.path.as_str(), name)
            } else {
                match import.path.rsplit_once('.') {
                    Some((class, member)) if member == name => (class, member),
                    _ => continue,
                }
            };
            for found in self.members(&Ty::class(class)) {
                if let Member::Field(f) = &found.member
                    && f.name == member
                    && f.is_static
                {
                    return Some(f.ty.clone());
                }
            }
        }
        None
    }

    fn this_type(&self, class: &ClassInfo) -> Ty {
        Ty::Class {
            name: class.name.clone(),
            args: class
                .type_params
                .iter()
                .map(|v| Ty::Var(v.clone()))
                .collect(),
        }
    }

    /// The element type when iterating over a value of type `ty`.
    fn element_type(&self, ty: &Ty) -> Option<Ty> {
        if let Ty::Array(inner) = ty {
            return Some((**inner).clone());
        }
        let Ty::Class { name, args } = ty.upper() else {
            return None;
        };
        let mut seen = HashSet::new();
        self.find_super(&name, &args, "java.lang.Iterable", &mut seen)
            .and_then(|args| args.into_iter().next())
            .map(|t| t.upper())
    }

    /// The type arguments with which class `name<args>` extends `target`.
    fn find_super(
        &self,
        name: &str,
        args: &[Ty],
        target: &str,
        seen: &mut HashSet<String>,
    ) -> Option<Vec<Ty>> {
        if name == target {
            return Some(args.to_vec());
        }
        if !seen.insert(name.to_owned()) {
            return None;
        }
        let info = self.class(name)?;
        let vars = &info.type_params;
        let map: HashMap<String, Ty> = if args.len() == vars.len() {
            vars.iter().cloned().zip(args.iter().cloned()).collect()
        } else {
            HashMap::new()
        };
        for sup in info.superclass.iter().chain(&info.interfaces) {
            let sup = self.resolve_ty(sup, info.ctx.as_deref(), vars).subst(&map);
            if let Ty::Class { name, args } = sup
                && let Some(found) = self.find_super(&name, &args, target, seen)
            {
                return Some(found);
            }
        }
        None
    }

    /// The return type of calling `name` on `ty` (with `argc` arguments when known).
    fn call_type(&self, ty: &Ty, name: &str, argc: usize, statics: bool) -> Option<Ty> {
        let found = self.members(ty);
        let mut best: Option<&Found> = None;
        for f in &found {
            if let Member::Method(m) = &f.member
                && m.name == name
                && !m.ctor
                && (!statics || m.is_static)
            {
                let fits = m.params.len() == argc || m.varargs && argc + 1 >= m.params.len();
                if best.is_none()
                    || fits
                        && !best.is_some_and(
                            |b| matches!(&b.member, Member::Method(bm) if bm.params.len() == argc),
                        )
                {
                    best = Some(f);
                    if fits {
                        break;
                    }
                }
            }
        }
        let f = best?;
        let Member::Method(m) = &f.member else {
            return None;
        };
        let ret = m.ret.subst(&f.map);
        // `getClass()` is typed by the compiler as `Class<? extends |T|>`.
        Some(match ret {
            Ty::Var(_) | Ty::Wildcard(_) | Ty::Super(_) => ret.upper(),
            other => other,
        })
    }

    /// Evaluates the expression whose last token is just before index `end` (so `toks[end]` is
    /// the `.` being completed).
    fn eval(&self, end: usize) -> Option<Val> {
        let start = self.chain_start(end)?;
        self.eval_range(start, end)
    }

    /// Finds where the chain ending before `end` starts; `None` when there is no expression.
    fn chain_start(&self, end: usize) -> Option<usize> {
        let mut j = end;
        loop {
            if j == 0 {
                return None;
            }
            let t = self.toks[j - 1];
            match t.kind {
                Kind::Ident => {
                    let word = t.text(self.src);
                    if lex::is_keyword(word) && !matches!(word, "this" | "super" | "class") {
                        return None;
                    }
                    j -= 1;
                }
                Kind::Punct(')') => {
                    let open = self.match_back(j - 1, '(', ')')?;
                    j = open;
                    // A call `name(…)` or `new T(…)`.
                    if j > 0
                        && self.toks[j - 1].kind == Kind::Ident
                        && !matches!(
                            self.text(j - 1),
                            "if" | "while" | "for" | "switch" | "catch" | "synchronized" | "return"
                        )
                    {
                        j -= 1;
                        j = self.new_start(j).unwrap_or(j);
                    } else if j > 0 && self.is(j - 1, '>') {
                        // `new Foo<>(…)`.
                        let lt = self.match_back(j - 1, '<', '>')?;
                        if lt > 0 && self.toks[lt - 1].kind == Kind::Ident {
                            j = self.new_start(lt - 1).unwrap_or(lt - 1);
                        }
                    }
                }
                Kind::Punct(']') => j = self.match_back(j - 1, '[', ']')?,
                Kind::Str | Kind::Char => j -= 1,
                _ => return None,
            }
            if j > 0 && self.is(j - 1, '.') {
                j -= 1;
                continue;
            }
            return Some(j);
        }
    }

    /// When the qualified name ending at token `name` follows `new`, the index of `new`.
    fn new_start(&self, name: usize) -> Option<usize> {
        let mut k = name;
        while k >= 2 && self.is(k - 1, '.') && self.toks[k - 2].kind == Kind::Ident {
            k -= 2;
        }
        (k > 0 && self.text(k - 1) == "new").then(|| k - 1)
    }

    fn match_back(&self, close_at: usize, open: char, close: char) -> Option<usize> {
        let mut depth = 0usize;
        let mut k = close_at + 1;
        while k > 0 {
            k -= 1;
            let t = self.toks[k];
            if t.is(close) {
                depth += 1;
            } else if t.is(open) {
                depth -= 1;
                if depth == 0 {
                    return Some(k);
                }
            }
        }
        None
    }

    /// Splits tokens `start..end` into chain links.
    fn segments(&self, start: usize, end: usize) -> Option<Vec<Seg>> {
        let mut segs = Vec::new();
        let mut j = start;
        while j < end {
            let t = self.toks[j];
            let seg = match t.kind {
                Kind::Ident if t.text(self.src) == "new" => {
                    let type_at = j + 1;
                    let (_, mut k) = source::parse_type(self.src, self.toks, type_at)?;
                    // Diamond `<>`.
                    if self.is(k, '<') && self.is(k + 1, '>') {
                        k += 2;
                    }
                    if self.is(k, '(') {
                        k = source::skip_balanced(self.toks, k, '(', ')');
                    } else if self.is(k, '[') {
                        // Array creation: `new int[3]`.
                        while self.is(k, '[') {
                            k = source::skip_balanced(self.toks, k, '[', ']');
                        }
                        if self.is(k, '{') {
                            k = source::skip_balanced(self.toks, k, '{', '}');
                        }
                    }
                    if self.is(k, '{') {
                        k = source::skip_balanced(self.toks, k, '{', '}');
                    }
                    j = k;
                    segs.push(Seg::New(type_at));
                    if self.is(j, '.') {
                        j += 1;
                    }
                    continue;
                }
                Kind::Ident => {
                    let word = t.text(self.src).to_owned();
                    if self.is(j + 1, '(') {
                        let close = source::skip_balanced(self.toks, j + 1, '(', ')');
                        let argc = self.count_args(j + 1, close);
                        j = close;
                        Seg::Call(word, argc)
                    } else {
                        j += 1;
                        match word.as_str() {
                            "this" => Seg::This,
                            "super" => Seg::Super,
                            _ => Seg::Name(word),
                        }
                    }
                }
                Kind::Str => {
                    j += 1;
                    Seg::Lit(Ty::string())
                }
                Kind::Char => {
                    j += 1;
                    Seg::Lit(Ty::Prim("char"))
                }
                Kind::Punct('(') => {
                    let close = source::skip_balanced(self.toks, j, '(', ')');
                    // A cast `(Type) expr` wrapped in parentheses: `((Type) x).`.
                    let inner = j + 1;
                    let seg = if self.is(inner, '(')
                        && let Some((_, after)) = source::parse_type(self.src, self.toks, inner + 1)
                        && self.is(after, ')')
                    {
                        Seg::Cast(inner + 1)
                    } else {
                        Seg::Paren(inner, close - 1)
                    };
                    j = close;
                    seg
                }
                Kind::Punct('[') => {
                    j = source::skip_balanced(self.toks, j, '[', ']');
                    Seg::Index
                }
                _ => return None,
            };
            segs.push(seg);
            if self.is(j, '.') {
                j += 1;
            }
        }
        Some(segs)
    }

    fn count_args(&self, open: usize, close: usize) -> usize {
        if close <= open + 2 {
            return 0;
        }
        let mut depth = 0usize;
        let mut count = 1;
        for k in open + 1..close - 1 {
            match self.toks[k].kind {
                Kind::Punct('(' | '[' | '{') => depth += 1,
                Kind::Punct(')' | ']' | '}') => depth = depth.saturating_sub(1),
                Kind::Punct(',') if depth == 0 => count += 1,
                _ => {}
            }
        }
        count
    }

    /// Evaluates the expression in tokens `start..end`.
    fn eval_range(&self, start: usize, end: usize) -> Option<Val> {
        if start >= end {
            return None;
        }
        // Literals and simple expressions as whole initializers.
        if end - start == 1 {
            match self.toks[start].kind {
                Kind::Num => {
                    let text = self.text(start).to_ascii_lowercase();
                    let ty = if text.ends_with('l') {
                        "long"
                    } else if text.ends_with('f') {
                        "float"
                    } else if text.contains('.') || text.ends_with('d') {
                        "double"
                    } else {
                        "int"
                    };
                    return Some(Val::Value(Ty::Prim(ty)));
                }
                Kind::Ident if matches!(self.text(start), "true" | "false") => {
                    return Some(Val::Value(Ty::Prim("boolean")));
                }
                _ => {}
            }
        }
        let segs = self.segments(start, end)?;
        let mut segs = segs.into_iter();
        let mut val = match segs.next()? {
            Seg::Name(n) => {
                if let Some(ty) = self.name_type(&n) {
                    Val::Value(ty)
                } else if let Some(q) = self.resolve_name(&n, &self.ctx) {
                    Val::Static(q)
                } else if self.index.is_package(&n) {
                    Val::Package(n)
                } else {
                    return None;
                }
            }
            Seg::Call(n, argc) => {
                let mut found = None;
                for class in &self.around {
                    if let Some(ty) = self.call_type(&self.this_type(class), &n, argc, false) {
                        found = Some(ty);
                        break;
                    }
                }
                Val::Value(found?)
            }
            Seg::This => Val::Value(self.this_type(self.around.first()?)),
            Seg::Super => {
                let class = self.around.first()?;
                let sup = class.superclass.clone().unwrap_or_else(Ty::object);
                Val::Value(self.resolve_ty(&sup, class.ctx.as_deref(), &class.type_params))
            }
            Seg::Lit(ty) => Val::Value(ty),
            Seg::New(at) | Seg::Cast(at) => {
                let (ty, mut k) = source::parse_type(self.src, self.toks, at)?;
                let mut ty = self.resolve_ty(&ty, Some(&self.ctx), &self.around_vars());
                // `new int[3]` is an array.
                while self.is(k, '[') {
                    ty = Ty::Array(Box::new(ty));
                    k = source::skip_balanced(self.toks, k, '[', ']');
                }
                Val::Value(ty)
            }
            Seg::Paren(a, b) => self.eval_range(a, b)?,
            Seg::Index => return None,
        };
        for seg in segs {
            val = match (val, seg) {
                (Val::Value(ty), Seg::Name(n)) => {
                    if matches!(ty, Ty::Array(_)) && n == "length" {
                        Val::Value(Ty::Prim("int"))
                    } else {
                        let found = self.members(&ty);
                        let field = found.iter().find_map(|f| match &f.member {
                            Member::Field(field) if field.name == n => {
                                Some(field.ty.subst(&f.map).upper())
                            }
                            _ => None,
                        })?;
                        Val::Value(field)
                    }
                }
                (Val::Value(ty), Seg::Call(n, argc)) => {
                    let ty = if matches!(ty, Ty::Array(_)) {
                        Ty::object()
                    } else {
                        ty
                    };
                    Val::Value(self.call_type(&ty, &n, argc, false)?)
                }
                (Val::Value(Ty::Array(inner)), Seg::Index) => Val::Value(*inner),
                (Val::Static(q), Seg::Name(n)) => {
                    let nested = format!("{q}.{n}");
                    if n == "class" {
                        Val::Value(Ty::Class {
                            name: "java.lang.Class".into(),
                            args: vec![Ty::class(q)],
                        })
                    } else if n == "this" {
                        Val::Value(Ty::class(q))
                    } else if let Some(ty) =
                        self.members(&Ty::class(q.clone()))
                            .iter()
                            .find_map(|f| match &f.member {
                                Member::Field(field) if field.name == n && field.is_static => {
                                    Some(field.ty.clone())
                                }
                                _ => None,
                            })
                    {
                        Val::Value(ty)
                    } else if self.has_class(&nested) {
                        Val::Static(nested)
                    } else {
                        return None;
                    }
                }
                (Val::Static(q), Seg::Call(n, argc)) => {
                    Val::Value(self.call_type(&Ty::class(q), &n, argc, true)?)
                }
                (Val::Package(p), Seg::Name(n)) => {
                    let full = format!("{p}.{n}");
                    if self.has_class(&full) {
                        Val::Static(full)
                    } else if self.index.is_package(&full) {
                        Val::Package(full)
                    } else {
                        return None;
                    }
                }
                _ => return None,
            };
        }
        Some(val)
    }

    /// Text to insert for calling method `name`: just the name when `(` already follows the
    /// caret, otherwise with parentheses and the caret between them when it takes arguments.
    fn call_insert(&self, name: &str, params: usize, cursor: usize) -> Insert {
        if self.src[cursor..]
            .trim_start_matches(|c: char| c.is_alphanumeric() || c == '_')
            .starts_with('(')
        {
            Insert::Text(name.to_owned())
        } else if params == 0 {
            Insert::Text(format!("{name}()"))
        } else {
            Insert::Snippet(format!("{name}($0)"))
        }
    }

    fn member_items(&self, val: &Val, cursor: usize, items: &mut Vec<(u8, Item)>) {
        match val {
            Val::Value(ty) => {
                let ty = ty.upper();
                if matches!(ty, Ty::Prim(_)) {
                    return;
                }
                if let Ty::Array(inner) = &ty {
                    items.push((
                        1,
                        Item {
                            label: "length".into(),
                            suffix: String::new(),
                            detail: "int".into(),
                            kind: kind::FIELD,
                            insert: Insert::Text("length".into()),
                            import: None,
                        },
                    ));
                    items.push((
                        1,
                        Item {
                            label: "clone".into(),
                            suffix: "()".into(),
                            detail: format!("{inner}[]"),
                            kind: kind::METHOD,
                            insert: self.call_insert("clone", 0, cursor),
                            import: None,
                        },
                    ));
                    self.add_members(&Ty::object(), false, cursor, items);
                    return;
                }
                self.add_members(&ty, false, cursor, items);
            }
            Val::Static(q) => {
                self.add_members(&Ty::class(q.clone()), true, cursor, items);
                for name in self.nested_classes(q) {
                    let info = self.class(&name);
                    items.push((
                        2,
                        Item {
                            label: simple_name(&name).to_owned(),
                            suffix: String::new(),
                            detail: q.clone(),
                            kind: class_kind(info.as_deref()),
                            insert: Insert::Text(simple_name(&name).to_owned()),
                            import: None,
                        },
                    ));
                }
                for word in ["class", "this"] {
                    items.push((
                        6,
                        Item {
                            label: word.into(),
                            suffix: String::new(),
                            detail: String::new(),
                            kind: kind::KEYWORD,
                            insert: Insert::Text(word.into()),
                            import: None,
                        },
                    ));
                }
            }
            Val::Package(p) => self.package_items(p, false, items),
        }
    }

    fn nested_classes(&self, outer: &str) -> Vec<String> {
        let prefix = format!("{outer}.");
        let mut out: Vec<String> = self
            .index
            .simple_names()
            .flat_map(|(_, names)| names.iter())
            .filter(|n| n.starts_with(&prefix) && !n[prefix.len()..].contains('.'))
            .cloned()
            .collect();
        for name in self.own.keys() {
            if name.starts_with(&prefix)
                && !name[prefix.len()..].contains('.')
                && !out.contains(name)
            {
                out.push(name.clone());
            }
        }
        out
    }

    fn add_members(&self, ty: &Ty, statics: bool, cursor: usize, items: &mut Vec<(u8, Item)>) {
        let mut seen = HashSet::new();
        for found in self.members(ty) {
            match &found.member {
                Member::Field(f) => {
                    if statics != f.is_static && !(statics && f.is_enum)
                        || !self.visible(&found.owner, f.access)
                    {
                        continue;
                    }
                    if !seen.insert(("f", f.name.clone(), String::new())) {
                        continue;
                    }
                    let k = if f.is_enum {
                        kind::ENUM_MEMBER
                    } else if f.is_static && f.is_final {
                        kind::CONSTANT
                    } else {
                        kind::FIELD
                    };
                    items.push((
                        1,
                        Item {
                            label: f.name.clone(),
                            suffix: String::new(),
                            detail: f.ty.subst(&found.map).to_string(),
                            kind: k,
                            insert: Insert::Text(f.name.clone()),
                            import: None,
                        },
                    ));
                }
                Member::Method(m) => {
                    if m.ctor || statics != m.is_static || !self.visible(&found.owner, m.access) {
                        continue;
                    }
                    let params = m.params_text(&found.map);
                    let erased = m.params_text(&HashMap::new());
                    if !seen.insert(("m", m.name.clone(), erased)) {
                        continue;
                    }
                    items.push((
                        1,
                        Item {
                            label: m.name.clone(),
                            suffix: params,
                            detail: m.ret.subst(&found.map).to_string(),
                            kind: kind::METHOD,
                            insert: self.call_insert(&m.name, m.params.len(), cursor),
                            import: None,
                        },
                    ));
                }
            }
        }
    }

    fn package_items(&self, package: &str, statics_too: bool, items: &mut Vec<(u8, Item)>) {
        for sub in self.index.subpackages(package) {
            let label = simple_name(&sub).to_owned();
            items.push((
                3,
                Item {
                    label: label.clone(),
                    suffix: String::new(),
                    detail: sub.clone(),
                    kind: kind::MODULE,
                    insert: Insert::Text(label),
                    import: None,
                },
            ));
        }
        let mut classes = self.index.classes_in(package);
        for name in self.own.keys() {
            if name.rsplit_once('.').is_some_and(|(p, _)| p == package) && !classes.contains(name) {
                classes.push(name.clone());
            }
        }
        for name in classes {
            let label = simple_name(&name).to_owned();
            items.push((
                2,
                Item {
                    label: label.clone(),
                    suffix: String::new(),
                    detail: package.to_owned(),
                    kind: kind::CLASS,
                    insert: Insert::Text(label),
                    import: None,
                },
            ));
        }
        let _ = statics_too;
    }

    fn import_items(&self, stmt: usize, items: &mut Vec<(u8, Item)>) {
        let mut j = stmt + 1;
        let is_static = self.text(j) == "static";
        if is_static {
            j += 1;
        }
        let mut path = String::new();
        while j < self.before {
            path.push_str(self.text(j));
            j += 1;
        }
        let parent = path.strip_suffix('.').unwrap_or("");
        if !path.is_empty() && !path.ends_with('.') {
            return;
        }
        if parent.is_empty() {
            for top in self.index.subpackages("") {
                items.push((
                    3,
                    Item {
                        label: top.clone(),
                        suffix: String::new(),
                        detail: String::new(),
                        kind: kind::MODULE,
                        insert: Insert::Text(top),
                        import: None,
                    },
                ));
            }
            return;
        }
        if self.has_class(parent) {
            // Nested classes, and static members for `import static`.
            for name in self.nested_classes(parent) {
                let label = simple_name(&name).to_owned();
                items.push((
                    2,
                    Item {
                        label: label.clone(),
                        suffix: String::new(),
                        detail: parent.to_owned(),
                        kind: kind::CLASS,
                        insert: Insert::Text(label),
                        import: None,
                    },
                ));
            }
            if is_static {
                let mut seen = HashSet::new();
                for found in self.members(&Ty::class(parent)) {
                    let (name, k, detail, is_static) = match &found.member {
                        Member::Field(f) => {
                            (f.name.clone(), kind::FIELD, f.ty.to_string(), f.is_static)
                        }
                        Member::Method(m) => (
                            m.name.clone(),
                            kind::METHOD,
                            m.params_text(&HashMap::new()),
                            m.is_static && !m.ctor,
                        ),
                    };
                    if is_static
                        && self.visible(&found.owner, Access::Public)
                        && seen.insert(name.clone())
                    {
                        items.push((
                            1,
                            Item {
                                label: name.clone(),
                                suffix: String::new(),
                                detail,
                                kind: k,
                                insert: Insert::Text(name),
                                import: None,
                            },
                        ));
                    }
                }
                items.push((
                    5,
                    Item {
                        label: "*".into(),
                        suffix: String::new(),
                        detail: String::new(),
                        kind: kind::KEYWORD,
                        insert: Insert::Text("*".into()),
                        import: None,
                    },
                ));
            }
            return;
        }
        self.package_items(parent, is_static, items);
    }

    /// Whether class `full` can be named by its simple name here without a new import.
    fn visible_by_simple(&self, full: &str) -> bool {
        let simple = simple_name(full);
        self.resolve_name(simple, &self.ctx)
            .is_some_and(|r| r == full)
    }

    fn type_items(&self, prefix: &str, after_new: bool, items: &mut Vec<(u8, Item)>) {
        let make = |full: &str, group: u8, import: Option<String>| {
            let label = simple_name(full).to_owned();
            let info = if after_new || group <= 2 {
                self.class(full)
            } else {
                None
            };
            let pkg = full
                .strip_suffix(&label)
                .map(|p| p.trim_end_matches('.'))
                .unwrap_or("")
                .to_owned();
            let insert = if after_new {
                let generic = info.as_ref().is_some_and(|i| !i.type_params.is_empty());
                let interface = info.as_ref().is_some_and(|i| i.kind != ClassKind::Class);
                if interface {
                    Insert::Text(label.clone())
                } else if generic {
                    Insert::Snippet(format!("{label}<>($0)"))
                } else {
                    Insert::Snippet(format!("{label}($0)"))
                }
            } else {
                Insert::Text(label.clone())
            };
            Item {
                label,
                suffix: String::new(),
                detail: pkg,
                kind: class_kind(info.as_deref()),
                insert,
                import,
            }
        };
        // Types already visible: declared here, imported, same package, java.lang.
        let mut visible: Vec<String> = self
            .ctx
            .types
            .iter()
            .map(|(_, full)| full.clone())
            .collect();
        for import in self.ctx.imports.iter().filter(|i| !i.is_static) {
            if import.wildcard {
                visible.extend(self.index.classes_in(&import.path));
            } else {
                visible.push(import.path.clone());
            }
        }
        visible.extend(self.index.classes_in(&self.ctx.package));
        visible.extend(self.index.classes_in("java.lang"));
        let mut listed = HashSet::new();
        for full in visible {
            if matches(simple_name(&full), prefix) && listed.insert(full.clone()) {
                items.push((2, make(&full, 2, None)));
            }
        }
        // Everything else, with an import, once the name starts with a capital.
        if prefix.starts_with(char::is_uppercase) {
            for (simple, names) in self.index.simple_names() {
                if !matches(simple, prefix) {
                    continue;
                }
                for full in names {
                    if listed.contains(full)
                        || self.index.is_nested(full) && !self.visible_by_simple(full)
                    {
                        continue;
                    }
                    let import = (!self.visible_by_simple(full)).then(|| full.clone());
                    let group = if import.is_some() { 4 } else { 2 };
                    listed.insert(full.clone());
                    items.push((group, make(full, group, import)));
                }
            }
        }
    }

    fn general_items(
        &self,
        prefix: &str,
        cursor: usize,
        snippets: &[Snippet],
        items: &mut Vec<(u8, Item)>,
    ) {
        let vars = self.around_vars();
        let mut names = HashSet::new();
        for local in self.locals.iter().rev() {
            if !names.insert(local.name.clone()) || !matches(&local.name, prefix) {
                continue;
            }
            let detail = match &local.ty {
                LocalTy::Known(ty) => self.resolve_ty(ty, Some(&self.ctx), &vars).to_string(),
                _ => self
                    .name_type(&local.name)
                    .map(|t| t.to_string())
                    .unwrap_or_default(),
            };
            items.push((
                1,
                Item {
                    label: local.name.clone(),
                    suffix: String::new(),
                    detail,
                    kind: kind::VARIABLE,
                    insert: Insert::Text(local.name.clone()),
                    import: None,
                },
            ));
        }
        // Members of the classes around, static and not.
        for class in &self.around {
            let this = self.this_type(class);
            let mut members = Vec::new();
            self.add_members(&this, false, cursor, &mut members);
            self.add_members(&this, true, cursor, &mut members);
            for (_, item) in members {
                if !names.contains(&item.label) || item.kind == kind::METHOD {
                    items.push((2, item));
                }
            }
        }
        for import in self.ctx.imports.iter().filter(|i| i.is_static) {
            let (class, only) = if import.wildcard {
                (import.path.clone(), None)
            } else {
                match import.path.rsplit_once('.') {
                    Some((c, m)) => (c.to_owned(), Some(m.to_owned())),
                    None => continue,
                }
            };
            let mut members = Vec::new();
            self.add_members(&Ty::class(class), true, cursor, &mut members);
            for (_, item) in members {
                if only.as_ref().is_none_or(|m| *m == item.label) {
                    items.push((2, item));
                }
            }
        }
        self.type_items(prefix, false, items);
        general_words(prefix, snippets, items);
        let _ = self.model;
    }
}

/// Where to insert `import <name>;` in `src`, and the text to insert: after the last import,
/// otherwise after the package declaration, otherwise at the top. `None` when it is already
/// imported.
pub fn import_edit(src: &str, name: &str) -> Option<(usize, String)> {
    let toks = lex::tokens(src);
    let mut last_import_end = None;
    let mut package_end = None;
    let mut i = 0;
    while i < toks.len() {
        let word = toks[i].text(src);
        if toks[i].is('@') {
            // Annotations on the package.
            i += 2;
            continue;
        }
        if word != "import" && word != "package" {
            break;
        }
        let mut j = i;
        while j < toks.len() && !toks[j].is(';') {
            j += 1;
        }
        let text: String = toks[i + 1..j.min(toks.len())]
            .iter()
            .map(|t| t.text(src))
            .collect();
        let text = text.strip_prefix("static").unwrap_or(&text);
        if word == "import" {
            if text == name
                || text
                    .strip_suffix(".*")
                    .is_some_and(|p| name.rsplit_once('.').is_some_and(|(pkg, _)| pkg == p))
            {
                return None;
            }
            last_import_end = toks.get(j).map(|t| t.end);
        } else {
            package_end = toks.get(j).map(|t| t.end);
        }
        i = j + 1;
    }
    let line_end = |at: usize| src[at..].find('\n').map_or(src.len(), |n| at + n + 1);
    if let Some(end) = last_import_end {
        let at = line_end(end);
        let newline = if at == src.len() && !src.ends_with('\n') {
            "\n"
        } else {
            ""
        };
        return Some((at, format!("{newline}import {name};\n")));
    }
    if let Some(end) = package_end {
        let at = line_end(end);
        let newline = if at == src.len() && !src.ends_with('\n') {
            "\n"
        } else {
            ""
        };
        return Some((at, format!("{newline}\nimport {name};\n")));
    }
    Some((0, format!("import {name};\n\n")))
}

#[cfg(test)]
mod tests;

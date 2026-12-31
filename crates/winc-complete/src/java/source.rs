//! A light parse of Java sources: the package, imports and the types declared with their fields
//! and methods, and the local variables in scope at a position.
//!
//! It is a tolerant scan over tokens rather than a full grammar: anything it does not understand
//! is skipped up to the next `;` or balanced `}`, so half-written code still yields what is
//! around it. Types are kept as written; [`super::engine`] resolves them against the file's
//! [`Ctx`].

use std::sync::Arc;

use super::lex::{self, Kind, Tok};
use super::ty::{Access, ClassInfo, ClassKind, Ctx, Field, Import, Method, Ty};

/// What a source file declares.
#[derive(Debug, Clone, Default)]
pub struct FileModel {
    /// Package, imports and declared type names.
    pub ctx: Arc<Ctx>,
    /// Declared types, nested ones included.
    pub classes: Vec<ClassInfo>,
    /// Byte ranges of class bodies (between the braces) and the index of their class, outermost
    /// first.
    pub bodies: Vec<(usize, usize, usize)>,
}

impl FileModel {
    /// The innermost class whose body contains byte offset `at`.
    pub fn class_at(&self, at: usize) -> Option<&ClassInfo> {
        self.bodies
            .iter()
            .filter(|(s, e, _)| *s <= at && at <= *e)
            .max_by_key(|(s, _, _)| *s)
            .and_then(|(_, _, i)| self.classes.get(*i))
    }

    /// The classes whose bodies contain `at`, innermost first.
    pub fn classes_at(&self, at: usize) -> Vec<&ClassInfo> {
        let mut found: Vec<_> = self
            .bodies
            .iter()
            .filter(|(s, e, _)| *s <= at && at <= *e)
            .collect();
        found.sort_by_key(|(s, _, _)| std::cmp::Reverse(*s));
        found
            .iter()
            .filter_map(|(_, _, i)| self.classes.get(*i))
            .collect()
    }
}

struct Parser<'a> {
    src: &'a str,
    toks: &'a [Tok],
    package: String,
    classes: Vec<ClassInfo>,
    bodies: Vec<(usize, usize, usize)>,
}

impl<'a> Parser<'a> {
    fn text(&self, i: usize) -> &'a str {
        self.toks.get(i).map_or("", |t| t.text(self.src))
    }

    fn is(&self, i: usize, c: char) -> bool {
        self.toks.get(i).is_some_and(|t| t.is(c))
    }

    fn ident(&self, i: usize) -> bool {
        self.toks.get(i).is_some_and(|t| t.kind == Kind::Ident)
    }

    /// Index just past the token matching the opener at `i`.
    fn balanced(&self, i: usize, open: char, close: char) -> usize {
        skip_balanced(self.toks, i, open, close)
    }

    fn qualified(&self, mut i: usize) -> (String, usize) {
        let mut name = String::new();
        while self.ident(i) {
            name.push_str(self.text(i));
            if self.is(i + 1, '.') && self.ident(i + 2) {
                name.push('.');
                i += 2;
            } else {
                i += 1;
                break;
            }
        }
        (name, i)
    }

    /// Skips annotations at `i`.
    fn annotations(&self, mut i: usize) -> usize {
        while self.is(i, '@') && self.text(i + 1) != "interface" {
            let (_, next) = self.qualified(i + 1);
            i = next;
            if self.is(i, '(') {
                i = self.balanced(i, '(', ')');
            }
        }
        i
    }

    fn file(&mut self) -> Ctx {
        let mut ctx = Ctx::default();
        let mut i = self.annotations(0);
        if self.text(i) == "package" {
            let (name, next) = self.qualified(i + 1);
            ctx.package = name;
            i = next;
            while i < self.toks.len() && !self.is(i, ';') {
                i += 1;
            }
            i += 1;
        }
        self.package = ctx.package.clone();
        loop {
            if self.text(i) != "import" {
                if self.is(i, ';') {
                    i += 1;
                    continue;
                }
                break;
            }
            let is_static = self.text(i + 1) == "static";
            let (path, mut next) = self.qualified(i + 1 + usize::from(is_static));
            let wildcard = self.is(next, '.') && self.is(next + 1, '*');
            if wildcard {
                next += 2;
            }
            if !path.is_empty() {
                ctx.imports.push(Import {
                    path,
                    wildcard,
                    is_static,
                });
            }
            while next < self.toks.len() && !self.is(next, ';') && self.text(next) != "import" {
                next += 1;
            }
            i = if self.is(next, ';') { next + 1 } else { next };
        }
        while i < self.toks.len() {
            i = self.member(i, None);
        }
        ctx
    }

    /// Parses one member at `i` (a type declaration at the top level), adding it to the class at
    /// `owner`. Returns the index after it; always moves forward.
    fn member(&mut self, start: usize, owner: Option<usize>) -> usize {
        let mut i = self.annotations(start);
        let mut access = if owner.is_some_and(|o| self.classes[o].kind == ClassKind::Interface) {
            Access::Public
        } else {
            Access::Package
        };
        let (mut is_static, mut is_final) = (
            owner.is_some_and(|o| self.classes[o].kind == ClassKind::Interface),
            false,
        );
        let interface_owner = owner.is_some_and(|o| self.classes[o].kind == ClassKind::Interface);
        let mut explicit_static = false;
        loop {
            i = self.annotations(i);
            let word = self.text(i);
            if !lex::MODIFIERS.contains(&word) || !self.ident(i) {
                break;
            }
            match word {
                "public" => access = Access::Public,
                "protected" => access = Access::Protected,
                "private" => access = Access::Private,
                "static" => {
                    is_static = true;
                    explicit_static = true;
                }
                "final" => is_final = true,
                _ => {}
            }
            i += 1;
        }
        let word = self.text(i);
        let at_interface = self.is(i, '@') && self.text(i + 1) == "interface";
        if matches!(word, "class" | "interface" | "enum" | "record") && self.ident(i)
            || at_interface
        {
            return self.type_decl(i + usize::from(at_interface), owner, access, word);
        }
        if self.is(i, '{') {
            return self.balanced(i, '{', '}');
        }
        if self.is(i, ';') {
            return i + 1;
        }
        let Some(owner) = owner else {
            return self.skip_statement(i).max(start + 1);
        };
        // Generic method type parameters.
        if self.is(i, '<') {
            i = skip_angles(self.toks, i);
        }
        let owner_simple = super::ty::simple_name(&self.classes[owner].name).to_owned();
        // Constructor: `Name(`.
        if self.text(i) == owner_simple && self.is(i + 1, '(') {
            let (params, names, varargs, next) = self.params(i + 1);
            self.classes[owner].methods.push(Method {
                name: owner_simple,
                params,
                param_names: names,
                ret: Ty::Prim("void"),
                access,
                is_static: false,
                varargs,
                ctor: true,
            });
            return self.after_method(next).max(start + 1);
        }
        let Some((ty, next)) = parse_type(self.src, self.toks, i) else {
            return self.skip_statement(i).max(start + 1);
        };
        i = next;
        if !self.ident(i) || lex::is_keyword(self.text(i)) {
            return self.skip_statement(i).max(start + 1);
        }
        let name = self.text(i).to_owned();
        if self.is(i + 1, '(') {
            let (params, names, varargs, next) = self.params(i + 1);
            self.classes[owner].methods.push(Method {
                name,
                params,
                param_names: names,
                ret: ty,
                access: if interface_owner && access == Access::Package {
                    Access::Public
                } else {
                    access
                },
                is_static: explicit_static,
                varargs,
                ctor: false,
            });
            return self.after_method(next).max(start + 1);
        }
        // Fields: `Type a = …, b[] = …;`
        loop {
            if !self.ident(i) {
                break;
            }
            let fname = self.text(i).to_owned();
            i += 1;
            let mut fty = ty.clone();
            while self.is(i, '[') && self.is(i + 1, ']') {
                fty = Ty::Array(Box::new(fty));
                i += 2;
            }
            self.classes[owner].fields.push(Field {
                name: fname,
                ty: fty,
                access,
                is_static,
                is_final: is_final || interface_owner,
                is_enum: false,
            });
            if self.is(i, '=') {
                i = skip_expression(self.toks, i + 1);
            }
            if self.is(i, ',') {
                i += 1;
                continue;
            }
            break;
        }
        if self.is(i, ';') {
            i += 1;
        }
        i.max(start + 1)
    }

    /// Skips to just after the next `;` at this level, or to a `}` closing this level (not
    /// consumed), skipping balanced braces.
    fn skip_statement(&self, mut i: usize) -> usize {
        while i < self.toks.len() {
            if self.is(i, ';') {
                return i + 1;
            }
            if self.is(i, '}') {
                return i;
            }
            if self.is(i, '{') {
                return self.balanced(i, '{', '}');
            }
            if self.is(i, '(') {
                i = self.balanced(i, '(', ')');
                continue;
            }
            i += 1;
        }
        i
    }

    /// After a parameter list: skips `throws …` and the body or `;`.
    fn after_method(&self, mut i: usize) -> usize {
        while i < self.toks.len() && !self.is(i, '{') && !self.is(i, ';') && !self.is(i, '}') {
            i += 1;
        }
        if self.is(i, '{') {
            self.balanced(i, '{', '}')
        } else if self.is(i, ';') {
            i + 1
        } else {
            i
        }
    }

    /// Parses `( Type name, … )` at `i`; returns types, names, whether variable arity, and the
    /// index after `)`.
    fn params(&self, i: usize) -> (Vec<Ty>, Vec<String>, bool, usize) {
        let end = self.balanced(i, '(', ')');
        let mut tys = Vec::new();
        let mut names = Vec::new();
        let mut varargs = false;
        let mut j = i + 1;
        while j + 1 < end {
            j = self.annotations(j);
            while self.text(j) == "final" {
                j = self.annotations(j + 1);
            }
            let Some((mut ty, next)) = parse_type(self.src, self.toks, j) else {
                break;
            };
            j = next;
            if self.is(j, '.') && self.is(j + 1, '.') && self.is(j + 2, '.') {
                ty = Ty::Array(Box::new(ty));
                varargs = true;
                j += 3;
            }
            if self.ident(j) {
                names.push(self.text(j).to_owned());
                j += 1;
            } else {
                names.push(String::new());
            }
            while self.is(j, '[') && self.is(j + 1, ']') {
                ty = Ty::Array(Box::new(ty));
                j += 2;
            }
            tys.push(ty);
            while j + 1 < end && !self.is(j, ',') {
                j += 1;
            }
            j += 1;
        }
        if names.iter().any(String::is_empty) {
            names.clear();
        }
        (tys, names, varargs, end)
    }

    fn type_decl(&mut self, i: usize, owner: Option<usize>, access: Access, word: &str) -> usize {
        let kind = match word {
            "interface" if self.is(i.wrapping_sub(1), '@') => ClassKind::Annotation,
            "interface" => ClassKind::Interface,
            "enum" => ClassKind::Enum,
            _ => ClassKind::Class,
        };
        let is_record = word == "record";
        let mut j = i + 1;
        if !self.ident(j) {
            return j;
        }
        let simple = self.text(j).to_owned();
        let name = match owner {
            Some(o) => format!("{}.{simple}", self.classes[o].name),
            None if self.package.is_empty() => simple.clone(),
            None => format!("{}.{simple}", self.package),
        };
        let mut info = ClassInfo::new(name, kind);
        info.access = access;
        j += 1;
        if self.is(j, '<') {
            let end = skip_angles(self.toks, j);
            let mut k = j + 1;
            let mut depth = 0;
            while k + 1 < end {
                match self.toks[k].kind {
                    Kind::Punct('<') => depth += 1,
                    Kind::Punct('>') => depth -= 1,
                    Kind::Ident if depth == 0 && (self.is(k - 1, '<') || self.is(k - 1, ',')) => {
                        info.type_params.push(self.text(k).to_owned());
                    }
                    _ => {}
                }
                k += 1;
            }
            j = end;
        }
        if is_record && self.is(j, '(') {
            let (tys, names, _, next) = self.params(j);
            for (ty, n) in tys.iter().zip(&names) {
                info.fields.push(Field {
                    name: n.clone(),
                    ty: ty.clone(),
                    access: Access::Private,
                    is_static: false,
                    is_final: true,
                    is_enum: false,
                });
                info.methods.push(Method {
                    name: n.clone(),
                    params: Vec::new(),
                    param_names: Vec::new(),
                    ret: ty.clone(),
                    access: Access::Public,
                    is_static: false,
                    varargs: false,
                    ctor: false,
                });
            }
            j = next;
        }
        while j < self.toks.len() && !self.is(j, '{') && !self.is(j, ';') {
            match self.text(j) {
                "extends" | "implements" | "permits" => {
                    let clause = self.text(j).to_owned();
                    j += 1;
                    while let Some((ty, next)) = parse_type(self.src, self.toks, j) {
                        j = next;
                        match clause.as_str() {
                            "extends" if kind == ClassKind::Class => info.superclass = Some(ty),
                            "extends" | "implements" => info.interfaces.push(ty),
                            _ => {}
                        }
                        if self.is(j, ',') {
                            j += 1;
                        } else {
                            break;
                        }
                    }
                }
                _ => j += 1,
            }
        }
        if !self.is(j, '{') {
            return j + 1;
        }
        let index = self.classes.len();
        if kind == ClassKind::Enum {
            info.superclass = Some(Ty::Class {
                name: "java.lang.Enum".into(),
                args: vec![Ty::class(info.name.clone())],
            });
        }
        let close = self.balanced(j, '{', '}');
        let body = (
            self.toks[j].end,
            self.toks.get(close - 1).map_or(self.src.len(), |t| t.start),
            index,
        );
        self.classes.push(info);
        self.bodies.push(body);
        let mut k = j + 1;
        if kind == ClassKind::Enum {
            // Constants up to `;` or the closing brace.
            let enum_ty = Ty::class(self.classes[index].name.clone());
            while k < close - 1 {
                k = self.annotations(k);
                if self.ident(k) {
                    let name = self.text(k).to_owned();
                    self.classes[index].fields.push(Field {
                        name,
                        ty: enum_ty.clone(),
                        access: Access::Public,
                        is_static: true,
                        is_final: true,
                        is_enum: true,
                    });
                    k += 1;
                }
                if self.is(k, '(') {
                    k = self.balanced(k, '(', ')');
                }
                if self.is(k, '{') {
                    k = self.balanced(k, '{', '}');
                }
                if self.is(k, ',') {
                    k += 1;
                    continue;
                }
                if self.is(k, ';') {
                    k += 1;
                }
                break;
            }
        }
        while k < close - 1 {
            let next = self.member(k, Some(index));
            k = if next <= k { k + 1 } else { next };
            if self.is(k, '}') && k >= close - 1 {
                break;
            }
            if self.is(k, '}') {
                k += 1;
            }
        }
        close
    }
}

/// Index just past the token matching the opener at `i` (or the end).
pub fn skip_balanced(toks: &[Tok], i: usize, open: char, close: char) -> usize {
    let mut depth = 0usize;
    let mut j = i;
    while j < toks.len() {
        if toks[j].is(open) {
            depth += 1;
        } else if toks[j].is(close) {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return j + 1;
            }
        }
        j += 1;
    }
    toks.len()
}

/// Skips `<…>` at `i`, giving the index after the matching `>`.
fn skip_angles(toks: &[Tok], i: usize) -> usize {
    let mut depth = 0usize;
    let mut j = i;
    while j < toks.len() {
        match toks[j].kind {
            Kind::Punct('<') => depth += 1,
            Kind::Punct('>') => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return j + 1;
                }
            }
            Kind::Punct(';' | '{' | '}' | '(' | ')' | '=') => return j,
            _ => {}
        }
        j += 1;
    }
    toks.len()
}

/// Skips an initializer expression starting at `i` up to the `,` or `;` that ends it.
fn skip_expression(toks: &[Tok], mut i: usize) -> usize {
    while i < toks.len() {
        match toks[i].kind {
            Kind::Punct(',' | ';' | '}') => return i,
            Kind::Punct('(') => i = skip_balanced(toks, i, '(', ')'),
            Kind::Punct('{') => i = skip_balanced(toks, i, '{', '}'),
            Kind::Punct('[') => i = skip_balanced(toks, i, '[', ']'),
            _ => i += 1,
        }
    }
    i
}

/// Parses a type written at token `i`: a primitive or (qualified) class name with optional type
/// arguments, then `[]` pairs. Returns the type and the index after it.
pub fn parse_type(src: &str, toks: &[Tok], i: usize) -> Option<(Ty, usize)> {
    let tok = toks.get(i)?;
    if tok.kind != Kind::Ident {
        return None;
    }
    let word = tok.text(src);
    if lex::is_keyword(word) {
        return None;
    }
    let (mut ty, mut j) = if let Some(p) = Ty::primitive(word) {
        (p, i + 1)
    } else {
        let mut name = word.to_owned();
        let mut j = i + 1;
        let mut args = Vec::new();
        loop {
            if toks.get(j).is_some_and(|t| t.is('<')) {
                let (a, next) = type_args(src, toks, j)?;
                args = a;
                j = next;
            }
            if toks.get(j).is_some_and(|t| t.is('.'))
                && toks
                    .get(j + 1)
                    .is_some_and(|t| t.kind == Kind::Ident && !lex::is_keyword(t.text(src)))
            {
                name.push('.');
                name.push_str(toks[j + 1].text(src));
                j += 2;
                continue;
            }
            break;
        }
        (Ty::Class { name, args }, j)
    };
    while toks.get(j).is_some_and(|t| t.is('[')) && toks.get(j + 1).is_some_and(|t| t.is(']')) {
        ty = Ty::Array(Box::new(ty));
        j += 2;
    }
    Some((ty, j))
}

fn type_args(src: &str, toks: &[Tok], i: usize) -> Option<(Vec<Ty>, usize)> {
    let mut j = i + 1;
    let mut args = Vec::new();
    if toks.get(j)?.is('>') {
        return Some((args, j + 1));
    }
    loop {
        let arg = if toks.get(j)?.is('?') {
            j += 1;
            match toks.get(j).map(|t| t.text(src)) {
                Some("extends") => {
                    let (b, next) = parse_type(src, toks, j + 1)?;
                    j = next;
                    Ty::Wildcard(Some(Box::new(b)))
                }
                Some("super") => {
                    let (b, next) = parse_type(src, toks, j + 1)?;
                    j = next;
                    Ty::Super(Box::new(b))
                }
                _ => Ty::Wildcard(None),
            }
        } else {
            let (t, next) = parse_type(src, toks, j)?;
            j = next;
            t
        };
        args.push(arg);
        let t = toks.get(j)?;
        if t.is(',') {
            j += 1;
        } else if t.is('>') {
            return Some((args, j + 1));
        } else {
            return None;
        }
    }
}

/// Parses a whole source file.
pub fn parse(src: &str) -> FileModel {
    let toks = lex::tokens(src);
    parse_tokens(src, &toks)
}

/// Parses a source file already split into `toks`.
pub fn parse_tokens(src: &str, toks: &[Tok]) -> FileModel {
    let mut p = Parser {
        src,
        toks,
        package: String::new(),
        classes: Vec::new(),
        bodies: Vec::new(),
    };
    let mut ctx = p.file();
    let prefix = if ctx.package.is_empty() {
        String::new()
    } else {
        format!("{}.", ctx.package)
    };
    for class in &p.classes {
        let local = class
            .name
            .strip_prefix(&prefix)
            .unwrap_or(&class.name)
            .to_owned();
        ctx.types.push((local, class.name.clone()));
    }
    let ctx = Arc::new(ctx);
    for class in &mut p.classes {
        class.ctx = Some(Arc::clone(&ctx));
    }
    FileModel {
        ctx,
        classes: p.classes,
        bodies: p.bodies,
    }
}

/// How a local variable's type is known.
#[derive(Debug, Clone, PartialEq)]
pub enum LocalTy {
    /// Written in the declaration.
    Known(Ty),
    /// `var x = <tokens>`: the type of the initializer expression in this token range.
    Init(usize, usize),
    /// `for (var x : <tokens>)`: the element type of the expression in this token range.
    Each(usize, usize),
    /// A lambda parameter without a written type.
    Unknown,
}

/// A local variable or parameter in scope.
#[derive(Debug, Clone, PartialEq)]
pub struct Local {
    /// The name.
    pub name: String,
    /// Its type.
    pub ty: LocalTy,
}

/// Local variables, parameters and lambda parameters visible at token index `upto` (tokens before
/// it are read), innermost scope last.
pub fn locals(src: &str, toks: &[Tok], upto: usize) -> Vec<Local> {
    let upto = upto.min(toks.len());
    let mut scopes: Vec<Vec<Local>> = vec![Vec::new()];
    let mut pending: Vec<Local> = Vec::new();
    let mut parens = 0usize;
    let mut i = 0;
    while i < upto {
        let t = toks[i];
        match t.kind {
            Kind::Punct('{') => {
                scopes.push(std::mem::take(&mut pending));
                i += 1;
                continue;
            }
            Kind::Punct('}') => {
                if scopes.len() > 1 {
                    scopes.pop();
                }
                pending.clear();
                i += 1;
                continue;
            }
            Kind::Punct('(') => parens += 1,
            Kind::Punct(')') => parens = parens.saturating_sub(1),
            Kind::Punct(';') if parens == 0 => pending.clear(),
            _ => {}
        }
        // Lambda parameters: `x ->` or `(a, b) ->`.
        if t.is('-')
            && toks
                .get(i + 1)
                .is_some_and(|n| n.is('>') && n.start == t.end)
        {
            if i > 0 && toks[i - 1].kind == Kind::Ident {
                pending.push(Local {
                    name: toks[i - 1].text(src).to_owned(),
                    ty: LocalTy::Unknown,
                });
            } else if i > 0 && toks[i - 1].is(')') {
                let mut j = i - 1;
                let mut names = Vec::new();
                while j > 0 {
                    j -= 1;
                    let tj = toks[j];
                    if tj.is('(') {
                        break;
                    }
                    if tj.kind == Kind::Ident
                        && toks.get(j + 1).is_some_and(|n| n.is(',') || n.is(')'))
                    {
                        names.push(tj.text(src).to_owned());
                    }
                }
                // Typed lambda parameters were already found as declarations.
                for name in names {
                    if !pending.iter().any(|l| l.name == name) {
                        pending.push(Local {
                            name,
                            ty: LocalTy::Unknown,
                        });
                    }
                }
            }
            i += 2;
            continue;
        }
        let can_start = i == 0
            || matches!(toks[i - 1].kind, Kind::Punct('{' | ';' | '}' | '(' | ','))
            || toks[i - 1].kind == Kind::Ident && toks[i - 1].text(src) == "final"
            || i >= 2 && toks[i - 2].is('@') && toks[i - 1].kind == Kind::Ident;
        if can_start && t.kind == Kind::Ident {
            let is_var = t.text(src) == "var";
            let parsed = if is_var {
                Some((Ty::class("var"), i + 1))
            } else {
                parse_type(src, toks, i)
            };
            if let Some((mut ty, mut j)) = parsed {
                let mut varargs = false;
                if toks.get(j).is_some_and(|x| x.is('.'))
                    && toks.get(j + 1).is_some_and(|x| x.is('.'))
                    && toks.get(j + 2).is_some_and(|x| x.is('.'))
                {
                    varargs = true;
                    j += 3;
                }
                if varargs {
                    ty = Ty::Array(Box::new(ty));
                }
                if j < upto
                    && toks[j].kind == Kind::Ident
                    && !lex::is_keyword(toks[j].text(src))
                    && toks.get(j + 1).is_some_and(|n| {
                        matches!(n.kind, Kind::Punct('=' | ';' | ',' | ':' | ')' | '['))
                    })
                {
                    let name = toks[j].text(src).to_owned();
                    let mut k = j + 1;
                    while toks.get(k).is_some_and(|x| x.is('['))
                        && toks.get(k + 1).is_some_and(|x| x.is(']'))
                    {
                        ty = Ty::Array(Box::new(ty));
                        k += 2;
                    }
                    let local_ty = if is_var {
                        match toks.get(k) {
                            Some(n) if n.is('=') => {
                                LocalTy::Init(k + 1, skip_expression(toks, k + 1))
                            }
                            Some(n) if n.is(':') => {
                                let end = expression_end(toks, k + 1);
                                LocalTy::Each(k + 1, end)
                            }
                            _ => LocalTy::Unknown,
                        }
                    } else {
                        LocalTy::Known(ty)
                    };
                    let local = Local { name, ty: local_ty };
                    if parens > 0 {
                        pending.push(local);
                    } else if let Some(scope) = scopes.last_mut() {
                        scope.push(local);
                    }
                    i = j + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
    let mut out: Vec<Local> = scopes.into_iter().flatten().collect();
    out.extend(pending);
    out
}

/// End of a for-each iterable expression: the `)` closing the `for`.
fn expression_end(toks: &[Tok], mut i: usize) -> usize {
    let mut depth = 0usize;
    while i < toks.len() {
        match toks[i].kind {
            Kind::Punct('(') | Kind::Punct('[') => depth += 1,
            Kind::Punct(')') | Kind::Punct(']') => {
                if depth == 0 {
                    return i;
                }
                depth -= 1;
            }
            Kind::Punct(';' | '{') => return i,
            _ => {}
        }
        i += 1;
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = r#"
package com.example.app;

import java.util.*;
import java.util.function.Function;
import static java.lang.Math.max;

@SuppressWarnings("x")
public class Shop<T extends Item> extends Base implements Runnable, Comparable<Shop<T>> {
    private final List<String> names = new ArrayList<>();
    public static int COUNT = 0, OTHER;
    protected Map<String, List<Integer>> stock;

    public Shop(String name, int... sizes) { this.x = 1; }

    @Override
    public void run() {
        int local = 3;
        for (String s : names) { }
    }

    public <R> R apply(Function<? super T, R> f) throws Exception { return null; }

    static class Inner { String label; void touch() {} }

    enum Color { RED, GREEN("g") { }, BLUE; int code; }

    interface Visitor { void visit(Item item); default int depth() { return 0; } }
}
"#;

    #[test]
    fn parses_declarations() {
        let model = parse(SRC);
        assert_eq!(model.ctx.package, "com.example.app");
        assert_eq!(model.ctx.imports.len(), 3);
        assert!(model.ctx.imports[0].wildcard);
        assert!(model.ctx.imports[2].is_static);
        let names: Vec<_> = model.classes.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "com.example.app.Shop",
                "com.example.app.Shop.Inner",
                "com.example.app.Shop.Color",
                "com.example.app.Shop.Visitor"
            ]
        );
        let shop = &model.classes[0];
        assert_eq!(shop.type_params, ["T"]);
        assert_eq!(shop.superclass.as_ref().unwrap().to_string(), "Base");
        assert_eq!(shop.interfaces.len(), 2);
        let fields: Vec<_> = shop
            .fields
            .iter()
            .map(|f| (f.name.as_str(), f.ty.to_string()))
            .collect();
        assert_eq!(
            fields,
            [
                ("names", "List<String>".into()),
                ("COUNT", "int".into()),
                ("OTHER", "int".into()),
                ("stock", "Map<String, List<Integer>>".into())
            ]
        );
        let methods: Vec<_> = shop.methods.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(methods, ["Shop", "run", "apply"]);
        assert!(shop.methods[0].ctor && shop.methods[0].varargs);
        assert_eq!(shop.methods[0].param_names, ["name", "sizes"]);
        let color = &model.classes[2];
        let constants: Vec<_> = color
            .fields
            .iter()
            .filter(|f| f.is_enum)
            .map(|f| f.name.as_str())
            .collect();
        assert_eq!(constants, ["RED", "GREEN", "BLUE"]);
        let visitor = &model.classes[3];
        assert_eq!(visitor.methods.len(), 2);
        assert_eq!(visitor.methods[0].access, Access::Public);
        let at = SRC.find("int local").unwrap();
        assert_eq!(model.class_at(at).unwrap().name, "com.example.app.Shop");
        let at = SRC.find("String label").unwrap();
        assert_eq!(
            model.class_at(at).unwrap().name,
            "com.example.app.Shop.Inner"
        );
    }

    #[test]
    fn finds_locals_in_scope() {
        let src = "class A { void f(String p, int[] q) { int a = 1; { int hidden; } var v = new B(); for (var e : list) { x(e) } Runnable r = () -> {}; list.forEach(it -> it.";
        let toks = lex::tokens(src);
        let locals = locals(src, &toks, toks.len());
        let names: Vec<_> = locals.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["p", "q", "a", "v", "r", "it"]);
        assert_eq!(
            locals[1].ty,
            LocalTy::Known(Ty::Array(Box::new(Ty::Prim("int"))))
        );
        assert!(matches!(locals[3].ty, LocalTy::Init(..)));
        let src = "class A { void f() { for (var e : items) { e.";
        let toks = lex::tokens(src);
        let locals = super::locals(src, &toks, toks.len());
        assert!(matches!(locals[0].ty, LocalTy::Each(..)));
    }
}

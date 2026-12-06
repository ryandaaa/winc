//! Java types and class models, and the class file descriptor and signature grammars.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

/// A Java type.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Ty {
    /// A primitive type or `void`.
    Prim(&'static str),
    /// A class or interface with type arguments. Names from class files are fully qualified with
    /// dots (`java.util.Map.Entry`); names from sources are as written until resolved.
    Class {
        /// The class name.
        name: String,
        /// Type arguments, empty for raw or non-generic types.
        args: Vec<Ty>,
    },
    /// A type variable such as `E`.
    Var(String),
    /// An array of the inner type.
    Array(Box<Ty>),
    /// `?` or `? extends T`.
    Wildcard(Option<Box<Ty>>),
    /// `? super T`.
    Super(Box<Ty>),
}

impl Ty {
    /// A class type without type arguments.
    pub fn class(name: impl Into<String>) -> Ty {
        Ty::Class {
            name: name.into(),
            args: Vec::new(),
        }
    }

    /// `java.lang.Object`.
    pub fn object() -> Ty {
        Ty::class("java.lang.Object")
    }

    /// `java.lang.String`.
    pub fn string() -> Ty {
        Ty::class("java.lang.String")
    }

    /// The primitive named `name`, if it is one.
    pub fn primitive(name: &str) -> Option<Ty> {
        super::lex::PRIMITIVES
            .iter()
            .find(|p| **p == name)
            .map(|p| Ty::Prim(p))
    }

    /// Replaces type variables by their values in `map`; unknown variables stay.
    pub fn subst(&self, map: &HashMap<String, Ty>) -> Ty {
        if map.is_empty() {
            return self.clone();
        }
        match self {
            Ty::Var(v) => map.get(v).cloned().unwrap_or_else(|| self.clone()),
            Ty::Class { name, args } => Ty::Class {
                name: name.clone(),
                args: args.iter().map(|a| a.subst(map)).collect(),
            },
            Ty::Array(inner) => Ty::Array(Box::new(inner.subst(map))),
            Ty::Wildcard(Some(b)) => Ty::Wildcard(Some(Box::new(b.subst(map)))),
            Ty::Super(b) => Ty::Super(Box::new(b.subst(map))),
            other => other.clone(),
        }
    }

    /// The type a value of this type behaves as: a wildcard's bound, `Object` for unbounded
    /// wildcards and type variables.
    pub fn upper(&self) -> Ty {
        match self {
            Ty::Wildcard(Some(b)) => b.upper(),
            Ty::Wildcard(None) | Ty::Super(_) | Ty::Var(_) => Ty::object(),
            other => other.clone(),
        }
    }

    /// The type written with simple class names, as shown in the list (`List<String>`).
    pub fn short(&self) -> String {
        self.to_string()
    }
}

/// The last dot-separated part of a class name.
pub fn simple_name(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Ty::Prim(p) => f.write_str(p),
            Ty::Class { name, args } => {
                f.write_str(simple_name(name))?;
                if !args.is_empty() {
                    f.write_str("<")?;
                    for (i, a) in args.iter().enumerate() {
                        if i > 0 {
                            f.write_str(", ")?;
                        }
                        write!(f, "{a}")?;
                    }
                    f.write_str(">")?;
                }
                Ok(())
            }
            Ty::Var(v) => f.write_str(v),
            Ty::Array(inner) => write!(f, "{inner}[]"),
            Ty::Wildcard(None) => f.write_str("?"),
            Ty::Wildcard(Some(b)) => write!(f, "? extends {b}"),
            Ty::Super(b) => write!(f, "? super {b}"),
        }
    }
}

/// What sort of type a class is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassKind {
    /// A class.
    Class,
    /// An interface.
    Interface,
    /// An enum.
    Enum,
    /// An annotation type.
    Annotation,
}

/// Who can see a member.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Access {
    /// Only the declaring class.
    Private,
    /// The package.
    Package,
    /// The package and subclasses.
    Protected,
    /// Everyone.
    Public,
}

impl Access {
    /// The access in class file flags.
    pub fn from_flags(flags: u16) -> Access {
        if flags & 0x0001 != 0 {
            Access::Public
        } else if flags & 0x0004 != 0 {
            Access::Protected
        } else if flags & 0x0002 != 0 {
            Access::Private
        } else {
            Access::Package
        }
    }
}

/// A field.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    /// The name.
    pub name: String,
    /// The type.
    pub ty: Ty,
    /// Who can see it.
    pub access: Access,
    /// Whether it is `static`.
    pub is_static: bool,
    /// Whether it is `final`.
    pub is_final: bool,
    /// Whether it is an enum constant.
    pub is_enum: bool,
}

/// A method or constructor.
#[derive(Debug, Clone, PartialEq)]
pub struct Method {
    /// The name; constructors are named after their class.
    pub name: String,
    /// Parameter types.
    pub params: Vec<Ty>,
    /// Parameter names when known (sources), otherwise empty.
    pub param_names: Vec<String>,
    /// The return type; `void` for constructors.
    pub ret: Ty,
    /// Who can see it.
    pub access: Access,
    /// Whether it is `static`.
    pub is_static: bool,
    /// Whether the last parameter is variable arity.
    pub varargs: bool,
    /// Whether it is a constructor.
    pub ctor: bool,
}

impl Method {
    /// The parameter list as shown in the list, such as `(int index, E element)`, with type
    /// variables replaced from `map`.
    pub fn params_text(&self, map: &HashMap<String, Ty>) -> String {
        let mut out = String::from("(");
        for (i, p) in self.params.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let ty = p.subst(map);
            if self.varargs
                && i + 1 == self.params.len()
                && let Ty::Array(inner) = &ty
            {
                out.push_str(&format!("{inner}..."));
            } else {
                out.push_str(&ty.to_string());
            }
            if let Some(name) = self.param_names.get(i) {
                out.push(' ');
                out.push_str(name);
            }
        }
        out.push(')');
        out
    }
}

/// Names visible in a source file: its package, imports and the types it declares.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ctx {
    /// The package, empty for the default package.
    pub package: String,
    /// Imports in order.
    pub imports: Vec<Import>,
    /// Types declared in the file: simple (or `Outer.Inner`) name and fully qualified name.
    pub types: Vec<(String, String)>,
}

/// An `import` declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    /// The imported name without `.*`.
    pub path: String,
    /// Whether it ends in `.*`.
    pub wildcard: bool,
    /// Whether it is `import static`.
    pub is_static: bool,
}

/// A class or interface.
#[derive(Debug, Clone, PartialEq)]
pub struct ClassInfo {
    /// Fully qualified name with dots, nested classes as `pkg.Outer.Inner`.
    pub name: String,
    /// What sort of type it is.
    pub kind: ClassKind,
    /// Who can see it.
    pub access: Access,
    /// Type parameter names.
    pub type_params: Vec<String>,
    /// The superclass, if any.
    pub superclass: Option<Ty>,
    /// Implemented or extended interfaces.
    pub interfaces: Vec<Ty>,
    /// Fields.
    pub fields: Vec<Field>,
    /// Methods and constructors.
    pub methods: Vec<Method>,
    /// For classes read from sources: the names visible in their file, against which the types
    /// written in them resolve. Class file types are already qualified.
    pub ctx: Option<Arc<Ctx>>,
}

impl ClassInfo {
    /// A class with nothing in it yet.
    pub fn new(name: String, kind: ClassKind) -> ClassInfo {
        ClassInfo {
            name,
            kind,
            access: Access::Public,
            type_params: Vec::new(),
            superclass: None,
            interfaces: Vec::new(),
            fields: Vec::new(),
            methods: Vec::new(),
            ctx: None,
        }
    }
}

/// Reads class file descriptors and signatures (JVMS 4.3 and 4.7.9.1).
pub struct SigReader<'a> {
    s: &'a [u8],
    at: usize,
}

impl<'a> SigReader<'a> {
    /// Starts reading `s`.
    pub fn new(s: &'a str) -> Self {
        SigReader {
            s: s.as_bytes(),
            at: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.s.get(self.at).copied()
    }

    fn eat(&mut self, b: u8) -> bool {
        if self.peek() == Some(b) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn until(&mut self, stops: &[u8]) -> String {
        let start = self.at;
        while let Some(b) = self.peek() {
            if stops.contains(&b) {
                break;
            }
            self.at += 1;
        }
        String::from_utf8_lossy(&self.s[start..self.at]).into_owned()
    }

    /// Reads one type, or `None` at the end or on malformed input.
    pub fn ty(&mut self) -> Option<Ty> {
        let b = self.peek()?;
        self.at += 1;
        Some(match b {
            b'B' => Ty::Prim("byte"),
            b'C' => Ty::Prim("char"),
            b'D' => Ty::Prim("double"),
            b'F' => Ty::Prim("float"),
            b'I' => Ty::Prim("int"),
            b'J' => Ty::Prim("long"),
            b'S' => Ty::Prim("short"),
            b'Z' => Ty::Prim("boolean"),
            b'V' => Ty::Prim("void"),
            b'[' => Ty::Array(Box::new(self.ty()?)),
            b'T' => {
                let name = self.until(b";");
                self.eat(b';');
                Ty::Var(name)
            }
            b'L' => {
                let mut name = self.until(b"<;.").replace(['/', '$'], ".");
                let mut args = self.args()?;
                while self.eat(b'.') {
                    let inner = self.until(b"<;.");
                    name.push('.');
                    name.push_str(&inner);
                    args = self.args()?;
                }
                if !self.eat(b';') {
                    return None;
                }
                Ty::Class { name, args }
            }
            _ => return None,
        })
    }

    fn args(&mut self) -> Option<Vec<Ty>> {
        let mut args = Vec::new();
        if !self.eat(b'<') {
            return Some(args);
        }
        while !self.eat(b'>') {
            let arg = match self.peek()? {
                b'*' => {
                    self.at += 1;
                    Ty::Wildcard(None)
                }
                b'+' => {
                    self.at += 1;
                    Ty::Wildcard(Some(Box::new(self.ty()?)))
                }
                b'-' => {
                    self.at += 1;
                    Ty::Super(Box::new(self.ty()?))
                }
                _ => self.ty()?,
            };
            args.push(arg);
        }
        Some(args)
    }

    /// Reads formal type parameters `<T:bound;U::bound;>`, returning their names.
    pub fn type_params(&mut self) -> Option<Vec<String>> {
        let mut names = Vec::new();
        if !self.eat(b'<') {
            return Some(names);
        }
        while !self.eat(b'>') {
            let name = self.until(b":");
            if !self.eat(b':') {
                return None;
            }
            // Class bound (may be empty), then interface bounds.
            if self.peek() != Some(b':') {
                self.ty()?;
            }
            while self.eat(b':') {
                self.ty()?;
            }
            names.push(name);
        }
        Some(names)
    }

    /// Reads a method descriptor or signature: type parameters, parameters and return type.
    pub fn method(&mut self) -> Option<(Vec<String>, Vec<Ty>, Ty)> {
        let tparams = self.type_params()?;
        if !self.eat(b'(') {
            return None;
        }
        let mut params = Vec::new();
        while !self.eat(b')') {
            params.push(self.ty()?);
        }
        let ret = self.ty()?;
        Some((tparams, params, ret))
    }

    /// Reads a class signature: type parameters, superclass and interfaces.
    pub fn class(&mut self) -> Option<(Vec<String>, Ty, Vec<Ty>)> {
        let tparams = self.type_params()?;
        let superclass = self.ty()?;
        let mut interfaces = Vec::new();
        while self.peek().is_some() {
            interfaces.push(self.ty()?);
        }
        Some((tparams, superclass, interfaces))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_signatures() {
        let (tp, sup, ifs) = SigReader::new(
            "<E:Ljava/lang/Object;>Ljava/util/AbstractList<TE;>;Ljava/util/List<TE;>;Ljava/util/RandomAccess;",
        )
        .class()
        .unwrap();
        assert_eq!(tp, ["E"]);
        assert_eq!(sup.to_string(), "AbstractList<E>");
        assert_eq!(ifs.len(), 2);
        let (tp, params, ret) = SigReader::new("<T:Ljava/lang/Object;>([TT;)[TT;")
            .method()
            .unwrap();
        assert_eq!(tp, ["T"]);
        assert_eq!(params, [Ty::Array(Box::new(Ty::Var("T".into())))]);
        assert_eq!(ret.to_string(), "T[]");
        let (_, params, ret) = SigReader::new(
            "(Ljava/util/function/Function<-TT;+TR;>;)Ljava/util/stream/Stream<TR;>;",
        )
        .method()
        .unwrap();
        assert_eq!(params[0].to_string(), "Function<? super T, ? extends R>");
        assert_eq!(ret.to_string(), "Stream<R>");
        let ty = SigReader::new("Ljava/util/Map$Entry<TK;TV;>;")
            .ty()
            .unwrap();
        assert_eq!(
            ty,
            Ty::Class {
                name: "java.util.Map.Entry".into(),
                args: vec![Ty::Var("K".into()), Ty::Var("V".into())]
            }
        );
    }

    #[test]
    fn substitutes() {
        let map = HashMap::from([("E".to_owned(), Ty::string())]);
        let ty = Ty::Class {
            name: "java.util.Iterator".into(),
            args: vec![Ty::Var("E".into())],
        };
        assert_eq!(ty.subst(&map).to_string(), "Iterator<String>");
    }
}

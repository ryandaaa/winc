//! Reads the parts of a class file that completion needs (JVMS chapter 4): the class's name,
//! access, type parameters, supertypes, and its visible fields and methods with generic
//! signatures. Code, annotations and private members are skipped.

use super::ty::{Access, ClassInfo, ClassKind, Field, Method, SigReader, Ty};

const ACC_PRIVATE: u16 = 0x0002;
const ACC_STATIC: u16 = 0x0008;
const ACC_FINAL: u16 = 0x0010;
const ACC_BRIDGE: u16 = 0x0040;
const ACC_VARARGS: u16 = 0x0080;
const ACC_INTERFACE: u16 = 0x0200;
const ACC_SYNTHETIC: u16 = 0x1000;
const ACC_ANNOTATION: u16 = 0x2000;
const ACC_ENUM: u16 = 0x4000;

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn u8(&mut self) -> Option<u8> {
        let v = *self.b.get(self.at)?;
        self.at += 1;
        Some(v)
    }

    fn u16(&mut self) -> Option<u16> {
        let s = self.b.get(self.at..self.at + 2)?;
        self.at += 2;
        Some(u16::from_be_bytes([s[0], s[1]]))
    }

    fn u32(&mut self) -> Option<u32> {
        let s = self.b.get(self.at..self.at + 4)?;
        self.at += 4;
        Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    }

    fn skip(&mut self, n: usize) -> Option<()> {
        if self.at + n > self.b.len() {
            return None;
        }
        self.at += n;
        Some(())
    }
}

enum Const {
    Utf8(String),
    Class(u16),
    Other,
}

struct Pool(Vec<Const>);

impl Pool {
    fn utf8(&self, i: u16) -> Option<&str> {
        match self.0.get(i as usize)? {
            Const::Utf8(s) => Some(s),
            _ => None,
        }
    }

    fn class(&self, i: u16) -> Option<&str> {
        match self.0.get(i as usize)? {
            Const::Class(n) => self.utf8(*n),
            _ => None,
        }
    }
}

fn pool(r: &mut Reader) -> Option<Pool> {
    if r.u32()? != 0xCAFE_BABE {
        return None;
    }
    r.skip(4)?;
    let count = r.u16()? as usize;
    let mut out = Vec::with_capacity(count);
    out.push(Const::Other);
    while out.len() < count {
        let tag = r.u8()?;
        match tag {
            1 => {
                let len = r.u16()? as usize;
                let bytes = r.b.get(r.at..r.at + len)?;
                r.at += len;
                out.push(Const::Utf8(String::from_utf8_lossy(bytes).into_owned()));
            }
            7 => out.push(Const::Class(r.u16()?)),
            8 | 16 | 19 | 20 => {
                r.skip(2)?;
                out.push(Const::Other);
            }
            15 => {
                r.skip(3)?;
                out.push(Const::Other);
            }
            3 | 4 | 9 | 10 | 11 | 12 | 17 | 18 => {
                r.skip(4)?;
                out.push(Const::Other);
            }
            5 | 6 => {
                r.skip(8)?;
                out.push(Const::Other);
                out.push(Const::Other);
            }
            _ => return None,
        }
    }
    Some(Pool(out))
}

/// The class name (`java/util/Map$Entry` as `java.util.Map.Entry`) and access flags, without
/// reading members. Used to list classes quickly.
pub fn header(bytes: &[u8]) -> Option<(String, u16)> {
    let mut r = Reader { b: bytes, at: 0 };
    let pool = pool(&mut r)?;
    let access = r.u16()?;
    let name = pool.class(r.u16()?)?.replace(['/', '$'], ".");
    Some((name, access))
}

/// Reads attributes, returning the `Signature` attribute's value if present, and for a class the
/// inner class flags of the class itself.
fn attributes(
    r: &mut Reader,
    pool: &Pool,
    this: Option<u16>,
) -> Option<(Option<String>, Option<u16>)> {
    let count = r.u16()?;
    let mut signature = None;
    let mut inner = None;
    for _ in 0..count {
        let name = pool.utf8(r.u16()?).unwrap_or("");
        let len = r.u32()? as usize;
        let end = r.at + len;
        match name {
            "Signature" => signature = pool.utf8(r.u16()?).map(str::to_owned),
            "InnerClasses" if this.is_some() => {
                let n = r.u16()?;
                for _ in 0..n {
                    let class = r.u16()?;
                    r.skip(4)?;
                    let flags = r.u16()?;
                    if Some(class) == this {
                        inner = Some(flags);
                    }
                }
            }
            _ => {}
        }
        r.at = end;
        if r.at > r.b.len() {
            return None;
        }
    }
    Some((signature, inner))
}

/// Reads a class: its supertypes and its non-private, non-synthetic fields and methods.
pub fn parse(bytes: &[u8]) -> Option<ClassInfo> {
    let mut r = Reader { b: bytes, at: 0 };
    let pool = pool(&mut r)?;
    let mut access = r.u16()?;
    let this = r.u16()?;
    let name = pool.class(this)?.replace(['/', '$'], ".");
    let super_index = r.u16()?;
    let superclass = (super_index != 0)
        .then(|| pool.class(super_index))
        .flatten()
        .map(|n| Ty::class(n.replace(['/', '$'], ".")));
    let mut interfaces = Vec::new();
    for _ in 0..r.u16()? {
        let i = r.u16()?;
        if let Some(n) = pool.class(i) {
            interfaces.push(Ty::class(n.replace(['/', '$'], ".")));
        }
    }
    let kind = if access & ACC_ANNOTATION != 0 {
        ClassKind::Annotation
    } else if access & ACC_INTERFACE != 0 {
        ClassKind::Interface
    } else if access & ACC_ENUM != 0 {
        ClassKind::Enum
    } else {
        ClassKind::Class
    };
    let mut info = ClassInfo::new(name, kind);
    info.superclass = superclass;
    info.interfaces = interfaces;

    for _ in 0..r.u16()? {
        let flags = r.u16()?;
        let fname = pool.utf8(r.u16()?).unwrap_or("").to_owned();
        let desc = pool.utf8(r.u16()?).unwrap_or("").to_owned();
        let (sig, _) = attributes(&mut r, &pool, None)?;
        if flags & (ACC_PRIVATE | ACC_SYNTHETIC) != 0 {
            continue;
        }
        let ty = sig
            .as_deref()
            .and_then(|s| SigReader::new(s).ty())
            .or_else(|| SigReader::new(&desc).ty());
        let Some(ty) = ty else { continue };
        info.fields.push(Field {
            name: fname,
            ty,
            access: Access::from_flags(flags),
            is_static: flags & ACC_STATIC != 0,
            is_final: flags & ACC_FINAL != 0,
            is_enum: flags & ACC_ENUM != 0,
        });
    }

    for _ in 0..r.u16()? {
        let flags = r.u16()?;
        let mname = pool.utf8(r.u16()?).unwrap_or("").to_owned();
        let desc = pool.utf8(r.u16()?).unwrap_or("").to_owned();
        let (sig, _) = attributes(&mut r, &pool, None)?;
        if flags & (ACC_PRIVATE | ACC_SYNTHETIC | ACC_BRIDGE) != 0 || mname == "<clinit>" {
            continue;
        }
        let ctor = mname == "<init>";
        let erased = SigReader::new(&desc).method();
        let generic = sig.as_deref().and_then(|s| SigReader::new(s).method());
        // The signature of an inner class constructor may omit synthetic leading parameters;
        // prefer it only when it reads cleanly.
        let Some((_, params, ret)) = generic.or(erased) else {
            continue;
        };
        info.methods.push(Method {
            name: if ctor {
                super::ty::simple_name(&info.name).to_owned()
            } else {
                mname
            },
            params,
            param_names: Vec::new(),
            ret,
            access: Access::from_flags(flags),
            is_static: flags & ACC_STATIC != 0,
            varargs: flags & ACC_VARARGS != 0,
            ctor,
        });
    }

    let (sig, inner) = attributes(&mut r, &pool, Some(this))?;
    if let Some(flags) = inner {
        // Nested classes record their declared access here; the top-level flags only say public
        // or package.
        access = flags;
    }
    info.access = Access::from_flags(access);
    if let Some((tparams, sup, ifs)) = sig.as_deref().and_then(|s| SigReader::new(s).class()) {
        info.type_params = tparams;
        info.superclass = Some(sup);
        info.interfaces = ifs;
    }
    Some(info)
}

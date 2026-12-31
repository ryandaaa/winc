//! Java completion without a language server.
//!
//! [`index::Index`] knows every class on the class path: the JDK's (from `rt.jar`, `jmods` or
//! `ct.sym`), the project's jars and its sources. [`engine::complete`] reads the current file,
//! works out what the caret is completing (a member after `.`, an import, a plain name) and lists
//! the candidates.

pub mod classfile;
pub mod engine;
pub mod index;
pub mod jar;
pub mod lex;
pub mod source;
pub mod ty;

pub use index::Index;

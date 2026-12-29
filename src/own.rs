//! The program's modules that have the name of a lib module.
//!
//! In the program such a module is the only one of its name: with a `struct
//! Date` of its own, `Date` never means the lib's there. Its packages and
//! the lib itself keep the lib's, so both are in one build, and every step
//! of the compiler finds a module by its name. So the program's gets a name
//! of its own once the files are parsed: `Date` and [`MARK`], which no
//! program can write. Names written in the program that mean `Date` are
//! resolved to it (`Module::replaced`, see [`crate::resolve::candidates_in`]).
//!
//! The mark is never seen: messages leave it out ([`shown`]), and [`beam_name`]
//! gives the program's module its plain name on the BEAM,
//! `'Potion.Date'`, and the lib's the name `'Potion.Core.Date'`.

use crate::ast::{define_recursive, recursive_definition, Module, Type};
use crate::CompileOutput;

/// After the name of a program's module that a lib module has too.
pub const MARK: char = '\u{10F0A7}';

/// After the name of a lib module that the program has a module of too, where
/// one file is checked on its own (`crate::check_file`). There the program's
/// keeps its plain name, as an editor reads the names in the checked file.
pub const LIB_MARK: char = '\u{10F0A8}';

/// `text` without marks.
pub fn shown(text: &str) -> String {
    text.replace([MARK, LIB_MARK], "")
}

/// A message that names both the program's `Date` and the lib's says which is
/// which: "expected the lib's `Date`, found `Date`".
pub fn told_apart(message: String) -> String {
    let mut out = message;
    let marked: Vec<String> = out
        .match_indices(MARK)
        .map(|(i, _)| out[..i].rsplit(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.')).next().unwrap_or("").to_string())
        .collect();
    out = lib_named(&out);
    // The lib's `Core.Template` as programs write it, but in a comparison
    // with another `Template`.
    let compares = out.starts_with("type mismatch") || out.starts_with("operator");
    let short = crate::builtin::short_names(&out);
    let other = |n: &str| {
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        out.match_indices(n).any(|(i, _)| !out[..i].ends_with(|c| is_word(c) || c == '.') && !out[i + n.len()..].starts_with(is_word))
    };
    if !compares || !crate::builtin::core_names().any(|n| out.contains(&format!("Core.{n}")) && other(n)) {
        out = short;
    }
    // Only where two types are compared: another message may hold one that
    // was made before, without marks.
    if !out.starts_with("type mismatch") && !out.starts_with("operator") {
        return out;
    }
    for n in marked {
        out = out.replace(&format!(" `{n}`"), &format!(" the lib's `{n}`")).replace("the lib's the lib's", "the lib's");
    }
    out
}

/// "`Date`" with a [`LIB_MARK`] as "the lib's `Date`".
fn lib_named(message: &str) -> String {
    if !message.contains(LIB_MARK) {
        return message.to_string();
    }
    let mut out = String::new();
    // Every second part is between backquotes.
    for (i, part) in message.split('`').enumerate() {
        if i % 2 == 1 && part.contains(LIB_MARK) {
            out.push_str("the lib's ");
        }
        if i > 0 {
            // The one before this part, moved behind "the lib's".
            out.push('`');
        }
        out.push_str(part);
    }
    out
}

/// Gives the modules of `program` named in `lib` their own names, and all of
/// them the list of those names, which it returns (without the structs inside them).
pub fn mark(program: &mut [&mut Module], lib: &[String]) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    for m in program.iter() {
        if m.is_extern_only() {
            continue;
        }
        if lib.contains(&m.name) && !pairs.iter().any(|(old, _)| *old == m.name) {
            pairs.push((m.name.clone(), format!("{}{MARK}", m.name)));
        }
    }
    if pairs.is_empty() {
        return pairs;
    }
    // The structs inside them: `Shop.Item` of `Shop`.
    let inside: Vec<(String, String)> = program
        .iter()
        .filter_map(|m| {
            let (old, new) = pairs.iter().find(|(old, _)| Some(old) == m.private_to.as_ref())?;
            Some((m.name.clone(), format!("{new}{}", &m.name[old.len()..])))
        })
        .collect();
    let owners = pairs.clone();
    pairs.extend(inside);
    let renamed = |name: &str| pairs.iter().find(|(old, _)| old == name).map(|(_, new)| new.clone());
    // Their recursive types are known by the module's name since parsing.
    // (One that a lib type of the same name had before: that one again.)
    let mut recursive: Vec<(String, String)> = Vec::new();
    for m in program.iter() {
        let Some((_, new)) = owners.iter().find(|(old, _)| *old == m.name) else { continue };
        for d in &m.types {
            recursive.push((format!("{}.{}", m.name, d.name), format!("{new}.{}", d.name)));
        }
    }
    let known = |n: &str| recursive.iter().find(|(old, _)| old == n).map(|(_, new)| new.clone());
    for m in program.iter() {
        for d in m.types.iter().filter(|_| owners.iter().any(|(old, _)| *old == m.name)) {
            let old = format!("{}.{}", m.name, d.name);
            if let (Some((params, body)), Some(new)) = (recursive_definition(&old, d.params.len()), known(&old)) {
                define_recursive(&new, params, body.renamed(&known));
            }
        }
    }
    for m in program.iter_mut() {
        if owners.iter().any(|(old, _)| *old == m.name) {
            let _ = crate::parser::each_type(m, &mut |t, _, _| {
                *t = t.renamed(&known);
                Ok(())
            });
            for d in m.types.iter_mut() {
                d.ty = d.ty.renamed(&known);
            }
        }
        if let Some(new) = renamed(&m.name) {
            m.name = new;
        }
        if let Some(new) = m.private_to.as_deref().and_then(renamed) {
            m.private_to = Some(new);
        }
        m.replaced = pairs.clone();
    }
    crate::builtin::define_recursive_types();
    owners
}

/// `m` with the names as they were, for `potion doc`.
pub fn unmarked(m: &mut Module) {
    let plain = |n: &str| n.contains(MARK).then(|| shown(n));
    let _ = crate::parser::each_type(m, &mut |t, _, _| {
        *t = t.renamed(&plain);
        Ok(())
    });
    for d in m.types.iter_mut() {
        d.ty = d.ty.renamed(&plain);
    }
    for (t, _) in m.implements.iter_mut() {
        *t = t.renamed(&plain);
    }
    m.name = shown(&m.name);
}

thread_local! {
    /// The lib modules that the program being compiled has its own of.
    static REPLACED: std::cell::RefCell<Vec<String>> = Default::default();
}

/// While it lives, [`beam_name`] gives the lib's modules of these names
/// theirs.
pub struct Names(());

/// The names of the build whose modules [`mark`] was given.
pub fn names(replaced: &[(String, String)]) -> Names {
    REPLACED.with(|r| *r.borrow_mut() = replaced.iter().map(|(n, _)| n.clone()).collect());
    Names(())
}

impl Drop for Names {
    fn drop(&mut self) {
        REPLACED.with(|r| r.borrow_mut().clear());
    }
}

/// Module `name` (or its `Date@nif...`) as the BEAM's name for it has it: the
/// program's `Date` is `Date`, and the lib's `Core.Date`. (`Potion.` comes
/// before it, see [`crate::codegen::beam_module`].)
pub fn beam_name(name: &str) -> String {
    let base = name.split("@nif").next().unwrap_or(name);
    if REPLACED.with(|r| r.borrow().iter().any(|n| n == base)) {
        return format!("Core.{name}");
    }
    shown(name)
}

/// The outputs of the build with the names on the BEAM, without marks.
/// (The lib's code also writes some as atoms, `#"Potion.Date"` in `Json`. In
/// the program such an atom is what it says.)
pub fn finish(outputs: &mut [CompileOutput]) {
    let plain = |s: &mut String| {
        if s.contains(MARK) {
            *s = shown(s);
        }
    };
    let replaced = REPLACED.with(|r| r.borrow().clone());
    for o in outputs.iter_mut() {
        if o.lib {
            for n in &replaced {
                o.forms = o.forms.replace(&format!("'Potion.{n}'"), &format!("'Potion.Core.{n}'"));
            }
        }
        plain(&mut o.forms);
        plain(&mut o.bridge);
        if let Some(r) = &mut o.rust {
            plain(r);
        }
        o.module = beam_name(&o.module);
        if let Some(n) = &mut o.nif {
            *n = beam_name(n);
        }
        o.bodies.iter_mut().for_each(plain);
        if let Some(ast) = &mut o.ast {
            unmarked(ast);
        }
    }
}

impl Type {
    /// The type with the structs, interfaces and recursive types named anew
    /// where `f` gives another name.
    fn renamed(&self, f: &dyn Fn(&str) -> Option<String>) -> Type {
        let all = |ts: &[Type]| ts.iter().map(|t| t.renamed(f)).collect::<Vec<_>>();
        let one = |t: &Type| Box::new(t.renamed(f));
        let name = |n: &String| f(n).unwrap_or_else(|| n.clone());
        match self {
            Type::Struct(n, a) => Type::Struct(name(n), all(a)),
            Type::Interface(n, a) => Type::Interface(name(n), all(a)),
            Type::Rec(n, a) => Type::Rec(name(n), all(a)),
            Type::Named(n, a) => Type::Named(n.clone(), all(a)),
            Type::Native(n, a) => Type::Native(n.clone(), all(a)),
            Type::Pattern(n, a) => Type::Pattern(n.clone(), all(a)),
            Type::List(t) => Type::List(one(t)),
            Type::Pid(t) => Type::Pid(one(t)),
            Type::Server(t) => Type::Server(one(t)),
            Type::Fn(ps, r) => Type::Fn(all(ps), one(r)),
            Type::Map(k, v) => Type::Map(one(k), one(v)),
            Type::Tuple(ts) => Type::Tuple(all(ts)),
            Type::Union(ts) => Type::Union(all(ts)),
            t => t.clone(),
        }
    }
}

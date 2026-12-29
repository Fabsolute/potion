//! Several functions of one name, told apart by how many arguments they take.
//!
//! Every step of the compiler finds a function by its name, so where a
//! declaration has more than one `factorial`, each gets a name of its own as
//! soon as it is parsed: `factorial`, [`MARK`], and the most arguments it
//! takes. No program can write such a name. The type checker replaces the
//! name in each call by the one of the function that takes its arguments
//! (see `Sig::arities`); messages show `factorial/2` ([`shown`]), and on the
//! BEAM both are `factorial` again ([`beam`]), with 1 and 2 arguments.

use crate::ast::{AnnotationTarget, Function, Module};
use crate::error::{CompileError, Result};
use std::collections::HashMap;

/// Between a function's name and its number of arguments.
pub const MARK: char = '\u{E000}';

/// `factorial` of either name.
pub fn plain(name: &str) -> &str {
    name.split(MARK).next().unwrap_or(name)
}

/// The name of the `plain` that takes at most `most` arguments.
pub fn named(plain: &str, most: usize) -> String {
    format!("{plain}{MARK}{most}")
}

/// Whether the name says how many arguments the function takes.
pub fn is_named(name: &str) -> bool {
    name.contains(MARK)
}

/// For messages: `factorial/2` (and no marks of [`crate::own`]).
pub fn shown(text: &str) -> String {
    crate::own::shown(text).replace(MARK, "/")
}

/// The name on the BEAM, where the number of arguments is no part of it. The
/// compiler's own functions made from one (`factorial/2$...`), whose numbers
/// of arguments may be the same, keep it.
pub fn beam(name: &str) -> String {
    match name.split_once(MARK) {
        Some((plain, rest)) if rest.bytes().all(|b| b.is_ascii_digit()) => plain.to_string(),
        Some(_) => shown(name),
        None => name.to_string(),
    }
}

/// The fewest and the most arguments a function takes.
pub fn range(f: &Function) -> (usize, usize) {
    let params = &f.params[..f.params.len() - f.hidden_count()];
    (params.iter().filter(|p| p.default.is_none()).count(), params.len())
}

/// A number of arguments that both take.
pub fn overlap(a: (usize, usize), b: (usize, usize)) -> Option<usize> {
    let n = a.0.max(b.0);
    (n <= a.1.min(b.1)).then_some(n)
}

/// `1 argument`, `2 arguments`.
pub fn arguments(n: usize) -> String {
    format!("{n} argument{}", if n == 1 { "" } else { "s" })
}

/// `1 or 2`, `0, 2 or 3`.
pub fn numbers(ranges: impl IntoIterator<Item = (usize, usize)>) -> String {
    let mut ns: Vec<usize> = ranges.into_iter().flat_map(|(a, b)| a..=b).collect();
    ns.sort();
    ns.dedup();
    let last = ns.pop().map(|n| n.to_string()).unwrap_or_default();
    match ns.is_empty() {
        true => last,
        false => format!("{} or {last}", ns.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(", ")),
    }
}

/// Gives the functions of one name in a declaration (and in those inside it)
/// their own names. Two that take the same number of arguments are an error,
/// and so are two of a function that a server's process calls.
pub fn separate(module: &mut Module) -> Result<()> {
    for m in &mut module.structs {
        separate(m)?;
    }
    let interface = module.interface.is_some();
    let mut seen: HashMap<String, Vec<&Function>> = HashMap::new();
    let fixed: &[&str] = match (module.server, module.extern_server) {
        (true, _) => &["init", "receive", "terminate"],
        (_, true) => &["start"],
        _ => &[],
    };
    let natives = module.natives.iter().filter(|_| interface);
    let mut all: Vec<&Function> = module.functions.iter().chain(natives).collect();
    all.sort_by_key(|f| (f.span.file, f.span.line, f.span.col));
    for f in all {
        let name = plain(&f.name);
        let others = seen.entry(name.to_string()).or_default();
        if let Some((n, g)) = others.iter().find_map(|g| Some((overlap(range(g), range(f))?, *g))) {
            // Typed clauses with something between them.
            let types = |f: &Function| f.params.iter().map(|p| p.ty.clone()).collect::<Vec<_>>();
            if f.params.len() == g.params.len() && f.handler == g.handler && types(f) != types(g) {
                return Err(CompileError::new(
                    format!("`{name}` with {} is defined twice: definitions told apart by the types of their parameters stand one right after the other", arguments(shown_count(f, n))),
                    f.span,
                ));
            }
            return Err(CompileError::new(format!("`{name}` with {} is defined twice", arguments(shown_count(f, n))), f.span));
        }
        if !others.is_empty() && fixed.contains(&name) {
            return Err(CompileError::new(format!("`{name}` is a function the server's process calls: there is one of it"), f.span));
        }
        if let Some(p) = others.iter().chain([&f]).filter(|_| !others.is_empty()).find_map(|g| g.params.iter().find(|p| p.takes_rest())) {
            return Err(CompileError::new(format!("`{name}` with `...{}` takes any number of arguments, so it is the only `{name}`", p.name), f.span));
        }
        others.push(f);
    }
    let seen: HashMap<String, usize> = seen.into_iter().map(|(name, fs)| (name, fs.len())).collect();
    let several = |f: &Function| !is_named(&f.name) && seen[&f.name] > 1;
    let mut renamed = Vec::new();
    let natives = module.natives.iter_mut().filter(|_| interface);
    for f in module.functions.iter_mut().chain(natives).filter(|f| several(f)) {
        f.name = named(&f.name, range(f).1);
        renamed.push((f.span, f.name.clone()));
    }
    for a in &mut module.annotations {
        if let (AnnotationTarget::Function(name), Some((_, new))) = (&mut a.target, renamed.iter().find(|(s, _)| *s == a.on)) {
            *name = new.clone();
        }
    }
    Ok(())
}

/// As [`range`], without the `Caller<T>` of a server's `call`, which those
/// who call it do not give.
pub fn given(f: &Function) -> (usize, usize) {
    let (least, most) = range(f);
    let hidden = usize::from(f.caller().is_some());
    (least - hidden, most - hidden)
}

/// How many arguments a call gives: a server's state is not one of them.
fn shown_count(f: &Function, n: usize) -> usize {
    n - usize::from(f.handler.is_some() && n > 0)
}

/// The name of the `i`-th (from 1) definition of typed clauses.
pub fn typed_clause(name: &str, params: usize, i: usize) -> String {
    format!("{}@{params}@{i}", plain(name))
}


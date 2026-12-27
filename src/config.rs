//! `[application] config = "Settings.all"`: the settings of applications.
//!
//! The function is an ordinary one of the program. It gives a map from
//! applications to lists of their settings, which a module that the compiler
//! adds, [`MODULE`], puts in the applications' environments: its `apply()`
//! runs as the program starts (`potion run`, `start`, `test`, `repl` and a
//! release, see release/potion_env.erl), before anything else does.

use crate::ast::*;
use crate::error::CompileError;
use crate::lexer::Tok;

/// The module that sets the settings.
pub const MODULE: &str = "Config@";

/// [`MODULE`], for the function `call`.
pub fn module(call: &str) -> Module {
    let source = format!(
        r#"
extern module maps as PotionConfigMaps {{
    unchecked function to_list(settings: unknown): list<(atom, unknown)>;
}}
extern module application as PotionConfigApplication {{
    unchecked function set_env(config: list<(atom, unknown)>, options: list<(atom, bool)>): #ok;
}}
module Settings {{
    export function apply(): void {{
        PotionConfigApplication.set_env(PotionConfigMaps.to_list({call}()), [(#persistent, true)]);
    }}
}}
"#
    );
    let mut m = crate::lexer::lex(&source).and_then(crate::parser::parse).unwrap_or_else(|e| panic!("the config module: {}", e.render("config.rs", &source)));
    m.name = MODULE.into();
    m
}

/// The function `name` of `module`, which potion.toml names: exported, and
/// without parameters.
///
/// Without a written return type it gets that of settings, `map<atom,
/// list<(atom, unknown)>>`: found from its body, the first application's list would
/// say what the others may hold.
pub fn function<'a>(module: &'a mut Module, name: &str) -> Result<&'a Function, CompileError> {
    let all = |without: bool| module.functions.iter().position(|f| f.name == name && (!without || f.params.is_empty()));
    let Some(f) = all(true).or_else(|| all(false)).map(|k| &mut module.functions[k]) else {
        return Err(CompileError::new(format!("`{}` has no function `{name}`, which `config` in potion.toml names", module.name), module.span));
    };
    if !f.params.is_empty() {
        return Err(CompileError::new(format!("`{name}` gives the settings of applications (`config` in potion.toml), so it has no parameters"), f.span));
    }
    if f.visibility != Visibility::Export {
        return Err(CompileError::new(format!("`{name}` gives the settings of applications (`config` in potion.toml), so it is exported: `export function {name}()`"), f.span));
    }
    if f.infer {
        f.infer = false;
        f.found = true;
        f.ret = Type::Map(Box::new(Type::Atom), Box::new(Type::list(Type::Tuple(vec![Type::Atom, Type::unknown()]))));
    } else if f.ret == Type::Void {
        check(f)?;
    }
    Ok(f)
}

/// Checks the type of the settings: a map from applications (atoms) to
/// lists of a name (an atom) and a value.
pub fn check(f: &Function) -> Result<(), CompileError> {
    fn all(t: &Type, one: &dyn Fn(&Type) -> bool) -> bool {
        match t {
            Type::Union(ts) => ts.iter().all(|t| all(t, one)),
            t => one(t),
        }
    }
    let atom = |t: &Type| matches!(t, Type::Atom | Type::AtomLit(_));
    let pair = |t: &Type| matches!(t, Type::Tuple(ts) if ts.len() == 2 && all(&ts[0], &atom));
    let list = |t: &Type| matches!(t, Type::List(t) if all(t, &pair));
    if all(&f.ret, &|t| matches!(t, Type::Map(k, v) if all(k, &atom) && all(v, &list))) {
        return Ok(());
    }
    Err(CompileError::new(
        format!("`{}` gives the settings of applications (`config` in potion.toml): a map from each application to its settings, as in `{{logger: [level: #info]}}`, not `{}`", f.name, f.ret),
        f.span,
    ))
}

/// The function at `f`'s place in `source`, its file, as tokens without
/// places: whether it changed, apart from the code around it.
pub fn text(f: &Function, source: &str) -> String {
    let Ok(tokens) = crate::lexer::lex(source) else { return String::new() };
    let mut out = String::new();
    let mut depth = 0i32;
    let mut arrow = false;
    for t in tokens.iter().skip_while(|t| (t.span.line, t.span.col) < (f.span.line, f.span.col)) {
        out.push_str(&format!("{:?}\n", t.tok));
        match t.tok {
            Tok::LParen | Tok::LBracket | Tok::LBrace => depth += 1,
            Tok::RParen | Tok::RBracket | Tok::RBrace => depth -= 1,
            _ => {}
        }
        match t.tok {
            // `-> value;` ends at its `;`, `{ ... }` at its `}`.
            Tok::Arrow if depth == 0 => arrow = true,
            Tok::Semi if depth == 0 => break,
            Tok::RBrace if depth == 0 && !arrow => break,
            _ => {}
        }
    }
    out
}

//! `migrate 0.1 to 0.2 { ... }` blocks: checked here, compiled by `codegen`
//! into the module's `'$potion_migrations'/0` and `code_change/3`, which
//! `Potion.migrate@` (src/runtime/migrate.erl) runs.

use crate::ast::*;
use crate::error::{CompileError, Result};
use crate::version::Version;

/// The run-time module that converts states (see src/runtime/migrate.erl).
pub const MODULE: &str = "Potion.migrate@";

/// The module, as the `.abstr` contents of a build output.
pub const FORMS: &str = include_str!("runtime/migrate.forms");

/// The checks of a type-checked server or struct: the versions against the
/// project's (`None` outside a project), the fields each block names and
/// takes, and no calls of other servers in a block.
pub fn check(module: &Module, project_version: Option<&str>) -> Result<()> {
    if module.migrations.is_empty() {
        return Ok(());
    }
    let v = |s: &str| Version::parse(s).expect("normalized by the parser");
    if let Some(pv) = project_version {
        let project = Version::parse(pv).map_err(|e| CompileError::new(format!("{e} (potion.toml's `version`, which `migrate` blocks compare with)"), module.migrations[0].span))?;
        for m in &module.migrations {
            if v(&m.to) > project {
                return Err(CompileError::new(
                    format!("`migrate {} to {}` ends after the project's version, {pv} (potion.toml): a block ends at a version the project has reached", m.from, m.to),
                    m.span,
                ));
            }
        }
    }
    let fields: Vec<&StructField> = module.fields.iter().flatten().collect();
    let current = |f: &str| fields.iter().find(|x| x.name == f).map(|x| &x.ty);
    let func = |name: &str| module.functions.iter().find(|f| f.name == name).expect("a block's function");
    // The type of field `f` at version `at`, where the blocks say it: set by
    // the newest upgrade of it ending at or before `at`, or the field's type
    // now if no upgrade after `at` changes it.
    let type_at = |f: &str, at: &Version| -> Option<Type> {
        let set = module
            .migrations
            .iter()
            .filter(|m| v(&m.to) <= *at)
            .filter_map(|m| m.upgrades.iter().find(|(x, _)| x == f).map(|(_, n)| (v(&m.to), func(n).ret.clone())))
            .max_by(|a, b| a.0.cmp(&b.0));
        if let Some((_, t)) = set {
            return Some(t);
        }
        let later = module.migrations.iter().any(|m| v(&m.from) >= *at && m.upgrades.iter().any(|(x, _)| x == f));
        if later {
            return None;
        }
        current(f).cloned()
    };
    let changed_after = |f: &str, at: &Version| module.migrations.iter().any(|m| v(&m.from) >= *at && m.upgrades.iter().any(|(x, _)| x == f));
    let newest = module.migrations.iter().map(|m| v(&m.to)).max().unwrap();
    for m in &module.migrations {
        let (from, to) = (v(&m.from), v(&m.to));
        for (field, name) in &m.upgrades {
            let f = func(name);
            match current(field) {
                Some(t) if !changed_after(field, &to) => {
                    if f.ret != *t {
                        return Err(CompileError::new(format!("`upgrade {field}` returns `{}`, but field `{field}` is a `{t}`", f.ret), f.span));
                    }
                }
                None if !changed_after(field, &to) && (to == newest || project_version.is_some_and(|p| Version::parse(p).ok() == Some(to.clone()))) => {
                    return Err(CompileError::new(
                        format!("`upgrade {field}`: `{}` has no field `{field}` (an upgrade makes a field of the newer version, {})", module.name, m.to),
                        f.span,
                    ));
                }
                _ => {}
            }
            params_at(f, &from, &type_at, "upgrade", field)?;
        }
        for (field, name) in &m.downgrades {
            let f = func(name);
            if let Some(t) = type_at(field, &from) {
                if f.ret != t {
                    return Err(CompileError::new(format!("`downgrade {field}` returns `{}`, but field `{field}` was a `{t}` in {}", f.ret, m.from), f.span));
                }
            }
            params_at(f, &to, &type_at, "downgrade", field)?;
        }
        for (_, name) in m.upgrades.iter().chain(&m.downgrades) {
            no_server_calls(&func(name).body)?;
        }
    }
    Ok(())
}

/// The parameters of a block's function are fields of the version it starts
/// from, with their types there where the blocks say them.
fn params_at(f: &Function, at: &Version, type_at: &dyn Fn(&str, &Version) -> Option<Type>, kind: &str, field: &str) -> Result<()> {
    for p in &f.params {
        if let Some(t) = type_at(&p.name, at) {
            if p.ty != t {
                return Err(CompileError::new(format!("`{kind} {field}` takes field `{}` as a `{}`, but it is a `{t}` there", p.name, p.ty), p.span));
            }
        }
    }
    Ok(())
}

fn no_server_calls(body: &[Stmt]) -> Result<()> {
    fn expr(e: &Expr) -> Result<()> {
        let calls_server = match &e.kind {
            ExprKind::ServerCall(..) => true,
            ExprKind::Call(_, args) | ExprKind::RemoteCall(_, _, args) => args.first().and_then(|a| a.ty.as_ref()).is_some_and(|t| matches!(t, Type::Server(_))),
            _ => false,
        };
        if calls_server {
            return Err(CompileError::new(
                "a `migrate` block cannot call a server: it runs while the servers are being updated, and the other one may be waiting for this one",
                e.span,
            ));
        }
        e.children().into_iter().try_for_each(expr)?;
        e.blocks().into_iter().try_for_each(stmts)
    }
    fn stmts(body: &[Stmt]) -> Result<()> {
        for s in body {
            s.exprs().into_iter().try_for_each(expr)?;
            s.blocks().into_iter().try_for_each(stmts)?;
        }
        Ok(())
    }
    stmts(body)
}

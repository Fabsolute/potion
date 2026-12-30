//! The `lib` modules: Potion source built into the compiler.
//!
//! Every module in `lib/` is available to every program. Its exported types
//! (`Result`, `Option`) are used by their bare names, and its exported
//! functions are called with the module's name (`List.first(xs)`), without
//! `use` or declarations. A lib module is compiled into a program's output only
//! if the program calls one of its functions. A program's own module of the
//! same name replaces the lib module, in the program only (see [`crate::own`]).

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

use crate::ast::{Module, TypeDecl};

/// The lib files: their names in `lib/` and their text, built into the binary.
pub const FILES: &[(&str, &str)] = &[
    ("Core.potion", include_str!("../lib/Core.potion")),
    ("Core/Field.potion", include_str!("../lib/Core/Field.potion")),
    ("Core/Caller.potion", include_str!("../lib/Core/Caller.potion")),
    ("Core/Param.potion", include_str!("../lib/Core/Param.potion")),
    ("Core/Template.potion", include_str!("../lib/Core/Template.potion")),
    ("Core/Annotated.potion", include_str!("../lib/Core/Annotated.potion")),
    ("Date.potion", include_str!("../lib/Date.potion")),
    ("DateTime.potion", include_str!("../lib/DateTime.potion")),
    ("Atom.potion", include_str!("../lib/Atom.potion")),
    ("Bytes.potion", include_str!("../lib/Bytes.potion")),
    ("Clock.potion", include_str!("../lib/Clock.potion")),
    ("Command.potion", include_str!("../lib/Command.potion")),
    ("Command/Done.potion", include_str!("../lib/Command/Done.potion")),
    ("Command/Program.potion", include_str!("../lib/Command/Program.potion")),
    ("Folder.potion", include_str!("../lib/Folder.potion")),
    ("Duration.potion", include_str!("../lib/Duration.potion")),
    ("Decimal.potion", include_str!("../lib/Decimal.potion")),
    ("Application.potion", include_str!("../lib/Application.potion")),
    ("Env.potion", include_str!("../lib/Env.potion")),
    ("File.potion", include_str!("../lib/File.potion")),
    ("Float.potion", include_str!("../lib/Float.potion")),
    ("Fn.potion", include_str!("../lib/Fn.potion")),
    ("Html.potion", include_str!("../lib/Html.potion")),
    ("Inet.potion", include_str!("../lib/Inet.potion")),
    ("Int.potion", include_str!("../lib/Int.potion")),
    ("IO.potion", include_str!("../lib/IO.potion")),
    ("Core/Iterable.potion", include_str!("../lib/Core/Iterable.potion")),
    ("Json.potion", include_str!("../lib/Json.potion")),
    ("Json/Key.potion", include_str!("../lib/Json/Key.potion")),
    ("Log.potion", include_str!("../lib/Log.potion")),
    ("Keyword.potion", include_str!("../lib/Keyword.potion")),
    ("Node.potion", include_str!("../lib/Node.potion")),
    ("List.potion", include_str!("../lib/List.potion")),
    ("Map.potion", include_str!("../lib/Map.potion")),
    ("Markdown.potion", include_str!("../lib/Markdown.potion")),
    ("Math.potion", include_str!("../lib/Math.potion")),
    ("Option.potion", include_str!("../lib/Option.potion")),
    ("Path.potion", include_str!("../lib/Path.potion")),
    ("Process.potion", include_str!("../lib/Process.potion")),
    ("URI.potion", include_str!("../lib/URI.potion")),
    ("MIME.potion", include_str!("../lib/MIME.potion")),
    ("Regex.potion", include_str!("../lib/Regex.potion")),
    ("Html/Renderable.potion", include_str!("../lib/Html/Renderable.potion")),
    ("Result.potion", include_str!("../lib/Result.potion")),
    ("Sql.potion", include_str!("../lib/Sql.potion")),
    ("Core/SqlValue.potion", include_str!("../lib/Core/SqlValue.potion")),
    ("Core/JsonValue.potion", include_str!("../lib/Core/JsonValue.potion")),
    ("Core/SqlDatabase.potion", include_str!("../lib/Core/SqlDatabase.potion")),
    ("Core/SqlRows.potion", include_str!("../lib/Core/SqlRows.potion")),
    ("Unknown.potion", include_str!("../lib/Unknown.potion")),
    ("String.potion", include_str!("../lib/String.potion")),
    ("Stream.potion", include_str!("../lib/Stream.potion")),
    ("Json/Tagged.potion", include_str!("../lib/Json/Tagged.potion")),
    ("Operator.potion", include_str!("../lib/Operator.potion")),
    ("Task.potion", include_str!("../lib/Task.potion")),
    ("Tcp.potion", include_str!("../lib/Tcp.potion")),
    ("Tcp/Listener.potion", include_str!("../lib/Tcp/Listener.potion")),
    ("Tcp/Server.potion", include_str!("../lib/Tcp/Server.potion")),
    ("Tcp/Socket.potion", include_str!("../lib/Tcp/Socket.potion")),
    ("Udp.potion", include_str!("../lib/Udp.potion")),
    ("Udp/Packet.potion", include_str!("../lib/Udp/Packet.potion")),
    ("Udp/Socket.potion", include_str!("../lib/Udp/Socket.potion")),
    ("Unix.potion", include_str!("../lib/Unix.potion")),
];

/// The structs and interfaces that mean something to the compiler, by their
/// full names. They are in namespace `Core` (the folder lib/Core), and their
/// short names are found from everywhere, after all others (see [`in_core`]):
/// so a program may have a `struct Template` of its own next to a package
/// whose annotations take the lib's. The interfaces are in [`crate::ast`]
/// (`ITERABLE`, `SQL_VALUE`, ...).
pub const ANNOTATED: &str = "Core.Annotated";
pub const FIELD: &str = "Core.Field";
pub const CALLER: &str = "Core.Caller";
pub const PARAM: &str = "Core.Param";
pub const TEMPLATE: &str = "Core.Template";

/// The short names of what is in namespace `Core`: `Field`, `Iterable`, ...
pub fn core_names() -> impl Iterator<Item = &'static str> {
    FILES.iter().filter_map(|(file, _)| file.strip_prefix("Core/")?.strip_suffix(".potion"))
}

/// `Core.Field` for `Field`: the full name of what namespace `Core` has.
pub fn in_core(name: &str) -> Option<String> {
    core_names().any(|n| n == name).then(|| format!("Core.{name}"))
}

/// `Field` for `Core.Field`: a name as programs write it.
pub fn short(name: &str) -> &str {
    name.strip_prefix("Core.").filter(|s| core_names().any(|n| n == *s)).unwrap_or(name)
}

/// `text` with the short names of what is in namespace `Core`:
/// "`list<Iterable<int>>`" for "`list<Core.Iterable<int>>`".
pub fn short_names(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("Core.") {
        let (before, name) = (&rest[..at], &rest[at + "Core.".len()..]);
        let word = |c: char| c.is_alphanumeric() || c == '_';
        let end = name.find(|c| !word(c)).unwrap_or(name.len());
        out.push_str(before);
        if before.ends_with(|c| word(c) || c == '.') || !core_names().any(|n| n == &name[..end]) {
            out.push_str("Core.");
        }
        rest = name;
    }
    out + rest
}

/// `Json.Key`: what an annotation gives that names a field's JSON key.
pub const JSON_KEY: &str = "Json.Key";

/// The path a lib file is reported under (in errors and in the `-file`
/// attribute): `<potion lib>/Core.potion`. Editors can show the text from
/// [`source_of`] or from files written by [`write_to`].
pub fn path_of(file: &str) -> PathBuf {
    PathBuf::from(format!("<potion lib>/{file}"))
}

/// Whether `path` is a lib file's reported path.
pub fn is_lib_path(path: &Path) -> bool {
    path.starts_with("<potion lib>")
}

/// The lib file that declares module `name`, and its text.
pub fn source_of(name: &str) -> Option<(&'static str, &'static str)> {
    modules().iter().zip(FILES).find(|(m, _)| m.name == name).map(|(_, f)| *f)
}

/// lib/Core.potion as written (types not resolved): its patterns, for
/// [`crate::patterns::early`], which runs while the lib's types are being
/// resolved.
pub fn core_unresolved() -> &'static Module {
    parsed().iter().find(|m| m.name == "Core").expect("lib/Core.potion")
}

/// [`core_unresolved`], one for all who keep it.
pub fn core_as_written() -> Rc<Module> {
    thread_local! {
        static CORE: Rc<Module> = Rc::new(core_unresolved().clone());
    }
    CORE.with(|c| c.clone())
}

/// The lib as written (types not resolved), in [`FILES`] order. Every start
/// of the compiler reads all of it, so several threads share the work.
fn parsed() -> &'static [Module] {
    static PARSED: OnceLock<Vec<Module>> = OnceLock::new();
    PARSED.get_or_init(|| {
        let next = AtomicUsize::new(0);
        let work = || {
            let mut done = Vec::new();
            while let Some((file, text)) = FILES.get(next.fetch_add(1, Ordering::Relaxed)) {
                let module = crate::lexer::lex(text)
                    .and_then(|t| crate::parser::parse_lib(t, false))
                    .unwrap_or_else(|e| panic!("lib/{file}: {}", e.render(file, text)));
                done.push((*file, module));
            }
            done
        };
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
        let mut all = std::thread::scope(|scope| {
            // (Where no thread can be started, this one does it all.)
            let others: Vec<_> = (1..threads).map_while(|_| std::thread::Builder::new().spawn_scoped(scope, work).ok()).collect();
            let mut all = work();
            for other in others {
                all.extend(other.join().unwrap_or_else(|e| std::panic::resume_unwind(e)));
            }
            all
        });
        all.sort_by_key(|(file, _)| FILES.iter().position(|(f, _)| f == file));
        all.into_iter().map(|(_, m)| m).collect()
    })
}

/// The lib's modules, and the recursive types they define (`Json.Json`).
type Lib = (Vec<Module>, Vec<(String, (Vec<String>, crate::ast::Type))>);

fn lib() -> &'static Lib {
    static LIB: OnceLock<Lib> = OnceLock::new();
    LIB.get_or_init(|| {
        let before = crate::ast::recursive_names();
        let modules = FILES
            .iter()
            .zip(parsed())
            .map(|((file, text), m)| {
                let mut m = m.clone();
                crate::parser::resolve_types(&mut m, prelude()).unwrap_or_else(|e| panic!("lib/{file}: {}", e.render(file, text)));
                m
            })
            .collect();
        let recursive = crate::ast::recursive_names()
            .into_iter()
            .filter(|n| !before.contains(n))
            .filter_map(|(n, args)| crate::ast::recursive_definition(&n, args).map(|d| (n, d)))
            .collect();
        (modules, recursive)
    })
}

/// The parsed lib modules (types resolved), in [`FILES`] order.
pub fn modules() -> &'static [Module] {
    thread_local! {
        static DEFINED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    let (modules, recursive) = lib();
    // Recursive types are known per thread: the lib's, in every thread that
    // uses the lib.
    if !DEFINED.with(|d| d.replace(true)) {
        for (name, (params, body)) in recursive {
            if crate::ast::recursive_definition(name, params.len()).is_none() {
                crate::ast::define_recursive(name, params.clone(), body.clone());
            }
        }
    }
    modules
}

/// The lib's `Core`, one for all who keep it.
pub fn core() -> Rc<Module> {
    thread_local! {
        static CORE: Rc<Module> = Rc::new(modules().iter().find(|m| m.name == "Core").expect("lib/Core.potion").clone());
    }
    CORE.with(|c| c.clone())
}

/// Makes the lib's recursive types known again, after a program defined one
/// of the same name (a module `Json` with a recursive `type Json`).
pub fn define_recursive_types() {
    for (name, (params, body)) in &lib().1 {
        crate::ast::define_recursive(name, params.clone(), body.clone());
    }
}

/// The built-in function `name` as `lib/Core.potion` declares it (`native
/// function`); the compiler checks and compiles its calls itself.
pub fn native_function(name: &str) -> Option<&'static crate::ast::Function> {
    if crate::parser::ANNOTATION_FUNCTIONS.contains(&name) {
        return None;
    }
    modules().iter().find(|m| m.name == "Core")?.natives.iter().find(|f| f.name == name)
}

/// Whether `name` is a `native struct` of the lib: there are no values of it.
pub fn native_struct(name: &str) -> bool {
    modules().iter().any(|m| m.name == name && m.native)
}

/// Core's `annotation`, `deprecated` or `validates`, which work only after `@`.
pub fn annotation_function(name: &str) -> Option<&'static crate::ast::Function> {
    if !crate::parser::ANNOTATION_FUNCTIONS.contains(&name) {
        return None;
    }
    modules().iter().find(|m| m.name == "Core")?.natives.iter().find(|f| f.name == name)
}

/// The exported types of the lib modules, as written (not yet resolved):
/// every module can use them by name.
pub fn prelude() -> &'static [TypeDecl] {
    static PRELUDE: OnceLock<Vec<TypeDecl>> = OnceLock::new();
    PRELUDE.get_or_init(|| {
        let mut out: Vec<TypeDecl> = Vec::new();
        for ((file, text), m) in FILES.iter().zip(parsed()) {
            // Its patterns in its types replaced (`Result` is `Ok(T) | Error(E)`).
            let types = crate::patterns::early_types(m).unwrap_or_else(|e| panic!("lib/{file}: {}", e.render(file, text)));
            // Native types are known to the parser by name, but for the
            // capitalised ones (`Topic`), which a module may also define.
            // `Json.Check` has a name a program may well use: only by its
            // full name.
            for d in types.into_iter().filter(|d| (m.name.as_str(), d.name.as_str()) != ("Json", "Check") && d.export && !d.native) {
                assert!(!out.iter().any(|o| o.clash(&d).is_some()), "lib/{file}: type `{}` is exported twice in lib", d.name);
                out.push(d);
            }
        }
        out
    })
}

/// Writes the lib files into `dir` (for editors: go to definition), returning
/// their paths.
pub fn write_to(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    std::fs::create_dir_all(dir)?;
    FILES
        .iter()
        .map(|(file, text)| {
            let p = dir.join(file);
            std::fs::create_dir_all(p.parent().expect("in `dir`"))?;
            if std::fs::read_to_string(&p).ok().as_deref() != Some(*text) {
                std::fs::write(&p, text)?;
            }
            Ok(p)
        })
        .collect()
}

/// Another number for another compiler, or another lib.
pub fn fingerprint() -> u64 {
    use std::hash::{Hash, Hasher};
    static F: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *F.get_or_init(|| {
        let mut h = std::hash::DefaultHasher::new();
        FILES.hash(&mut h);
        std::env::current_exe().and_then(|p| p.metadata()).map(|m| (m.len(), m.modified().ok())).ok().hash(&mut h);
        h.finish()
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_lib_file_is_built_in() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("lib");
        let mut on_disk: Vec<String> = Vec::new();
        let mut folders = vec![dir.clone()];
        while let Some(folder) = folders.pop() {
            for path in std::fs::read_dir(&folder).unwrap().map(|e| e.unwrap().path()) {
                if path.is_dir() {
                    folders.push(path);
                } else if path.extension().is_some_and(|e| e == "potion") {
                    on_disk.push(path.strip_prefix(&dir).unwrap().to_string_lossy().replace('\\', "/"));
                }
            }
        }
        on_disk.sort();
        let mut listed: Vec<String> = super::FILES.iter().map(|(n, _)| n.to_string()).collect();
        listed.sort();
        assert_eq!(on_disk, listed, "add new lib files to builtin::FILES");
        assert_eq!(super::modules().len(), super::FILES.len());
        // What is in a namespace is in the namespace's folder.
        for (m, (file, _)) in super::modules().iter().zip(super::FILES) {
            assert_eq!(m.name.replace('.', "/") + ".potion", *file);
        }
        let names: Vec<&str> = super::prelude().iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["number", "atom", "Fn", "pid", "Ordering", "ref", "ref", "regex", "Sql", "Html", "task", "Failure", "ExitReason", "Down", "Topic", "node", "Result", "Option", "CommandError", "FileError", "IpAddress", "Json", "SqlError", "SocketError"]);
        assert_eq!(super::source_of("Core").map(|(f, _)| f), Some("Core.potion"));
        // Core declares every type the compiler implements.
        let core = &super::modules()[0];
        // Lists, maps and streams are `Iterable`s, as the compiler implements them.
        for (name, item) in [("list", "Iterable<T>"), ("map", "Iterable<(K, V)>"), ("stream", "Iterable<T>")] {
            let d = core.types.iter().find(|d| d.native && d.name == name).unwrap();
            assert_eq!(d.converts_to.as_ref().map(|t| t.to_string()).as_deref(), Some(item), "{name}");
        }
        assert!(super::modules().iter().any(|m| m.name == crate::ast::ITERABLE && m.interface.is_some()));
        for name in crate::parser::NATIVE_FUNCTIONS {
            let f = super::native_function(name).unwrap_or_else(|| panic!("lib/Core.potion lacks `native function {name}`"));
            assert_eq!(f.visibility, crate::ast::Visibility::Export, "{name}");
        }
        let sig = |n: &str| {
            let f = super::native_function(n).unwrap();
            let params: Vec<String> = f.params.iter().map(|p| format!("{}: {}", p.name, p.ty)).collect();
            let receives = f.receives.as_ref().map(|t| format!(" receives {t}")).unwrap_or_default();
            format!("{}<{}>({}): {}{receives}", f.name, f.type_params.join(", "), params.join(", "), f.ret)
        };
        // What a field of `fields<T>()` has (see `crate::fields`).
        let field = super::modules().iter().find(|m| m.name == super::FIELD).unwrap();
        assert!(field.native);
        let native: Vec<&str> = field.fields.iter().flatten().map(|f| f.name.as_str()).chain(field.natives.iter().map(|f| f.name.as_str())).collect();
        assert_eq!(native, ["name", "type", "of"]);
        // What the type checker implements.
        assert_eq!(sig("send"), "send<T>(to: pid<T>, message: T): void");
        assert_eq!(sig("self"), "self<T>(): pid<T> receives T");
        assert_eq!(sig("send_after"), "send_after<T>(to: pid<T>, message: T, ms: int): ref<#timer>");
        assert_eq!(sig("cancel_timer"), "cancel_timer<>(timer: ref<#timer>): bool");
        assert_eq!(sig("sleep"), "sleep<>(ms: int): void");
        assert_eq!(sig("monitor"), "monitor<T, K>(target: pid<T>, key: K): ref<#monitor>");
        for (name, arity) in crate::parser::NATIVE_TYPES {
            let d = core.types.iter().find(|d| d.name == name && d.native && d.params.len() == arity).unwrap_or_else(|| panic!("lib/Core.potion lacks `native type {name}` with {arity} type parameter(s)"));
            assert!(d.export, "{name}");
        }
    }
}

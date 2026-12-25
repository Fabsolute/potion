//! One run, inside the sandbox: compiles the program and becomes the Erlang
//! VM that runs it.
//!
//! Standard output is the only way out. The compiler's answer is its first
//! line: a 31 byte, then JSON ([`Compiled`]). What the program prints comes
//! next, and then the VM's answer, written the same way (runtime/tour_run.erl).

use crate::sandbox;
use potion::ast::{Type, Visibility};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub const FILE: &str = "main.potion";

/// The compiler's answer.
#[derive(Serialize, Deserialize, Default)]
pub struct Compiled {
    pub error: Option<Finding>,
    pub warnings: Vec<Finding>,
}

/// An error or a warning, and where it is.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Finding {
    pub message: String,
    pub line: usize,
    pub col: usize,
}

impl Finding {
    fn new(message: &str, span: potion::error::Span) -> Finding {
        Finding { message: message.to_string(), line: span.line, col: span.col }
    }
}

/// Where Erlang is (`ERLANG`, or where Docker's `erlang` images have it).
pub fn erlang() -> PathBuf {
    std::env::var_os("ERLANG").map_or("/usr/local/lib/erlang".into(), PathBuf::from)
}

/// Erlang's own start program. (`erl` is a shell script, and the sandbox has
/// no shell.)
fn erlexec(erlang: &Path) -> Result<PathBuf, String> {
    std::fs::read_dir(erlang)
        .map_err(|e| format!("{}: {e}", erlang.display()))?
        .flatten()
        .map(|d| d.path().join("bin/erlexec"))
        .find(|p| p.is_file())
        .ok_or_else(|| format!("no Erlang in {} (set ERLANG)", erlang.display()))
}

fn answer(compiled: &Compiled) {
    println!("\u{1f}{}", serde_json::to_string(compiled).unwrap());
}

/// `potion-tour sandbox <slot> <ebin>`, the program on standard input.
pub fn run(slot: u32, ebin: &Path) -> Result<(), String> {
    let erlang = erlang();
    let erlexec = erlexec(&erlang)?;
    let home = sandbox::enter(slot, &erlang, ebin)?;
    let mut source = String::new();
    std::io::stdin().read_to_string(&mut source).map_err(|e| e.to_string())?;

    let bin = erlexec.parent().unwrap();
    for (name, value) in [("ROOTDIR", erlang.as_path()), ("BINDIR", bin), ("EMU", Path::new("beam")), ("PROGNAME", Path::new("erl")), ("HOME", &home)] {
        std::env::set_var(name, value);
    }
    // The compiler asks it about regex literals.
    std::env::set_var("ERL", &erlexec);

    let options = potion::Options { no_nif: true, beam_fallback: true, keep_ast: true, ..Default::default() };
    let outputs = match potion::compile_sources_with(vec![(PathBuf::from(FILE), source)], &[], &options) {
        Ok(outputs) => outputs,
        Err(e) => {
            answer(&Compiled { error: Some(Finding::new(&e.error.message, e.error.span)), warnings: Vec::new() });
            return Ok(());
        }
    };
    let own = |o: &&potion::CompileOutput| !o.lib && !o.extern_only && o.kind != "runtime";
    let mut compiled = Compiled::default();
    for w in outputs.iter().filter(own).flat_map(|o| &o.warnings) {
        compiled.warnings.push(Finding::new(&w.message, w.span));
    }
    let main = outputs.iter().filter(own).find_map(|o| {
        let f = o.ast.as_ref()?.functions.iter().find(|f| f.name == "main" && f.params.is_empty() && f.visibility == Visibility::Export)?;
        Some((o.beam(), f.ret == Type::Void))
    });
    let Some((module, void)) = main else {
        let message = "the tour runs `export function main()`, and no module here has one".to_string();
        compiled.error = Some(Finding { message, line: 1, col: 1 });
        answer(&compiled);
        return Ok(());
    };

    let io = |e: std::io::Error| e.to_string();
    let work = home.join(".tour");
    std::fs::create_dir(&work).map_err(io)?;
    let mut files = Vec::new();
    // The lib and the run-time modules are in `ebin`, already compiled.
    for o in outputs.iter().filter(own) {
        let file = potion::write_forms(o, &work).map_err(io)?;
        files.push(potion::repl::erl_string(&file.display().to_string()));
    }
    let structs: Vec<String> = outputs
        .iter()
        .filter_map(|o| {
            let ast = o.ast.as_ref()?;
            let fields: Vec<String> = ast.fields.as_ref()?.iter().map(|f| format!("{{{}, any}}", potion::codegen::atom(&f.name))).collect();
            let name = potion::codegen::atom(&potion::codegen::struct_atom(&o.module));
            Some(format!("{name} => {{{}, [{}]}}", potion::repl::erl_string(&o.module), fields.join(", ")))
        })
        .collect();
    let plan = work.join("plan");
    let text = format!("{{[{}], {}, {void}, #{{{}}}}}.\n", files.join(", "), potion::codegen::atom(&module), structs.join(", "));
    std::fs::write(&plan, text).map_err(io)?;
    answer(&compiled);
    std::io::stdout().flush().map_err(io)?;

    use std::os::unix::process::CommandExt;
    let error = std::process::Command::new(&erlexec)
        .env_remove("ERL")
        // One scheduler of each kind, no input, small tables. (`+JMsingle`:
        // machine code without a memory file, which the file size limit stops.)
        .args(["-noshell", "-noinput", "+S", "1:1", "+SDcpu", "1:1", "+SDio", "1", "+A", "1", "+P", "65536", "+Q", "1024", "+t", "262144"])
        .args(["+pc", "unicode", "+Bd", "+JMsingle", "true", "-pa"])
        .arg(ebin)
        .args(["-s", "tour_run", "main", "-extra"])
        .arg(&plan)
        .stdin(std::process::Stdio::null())
        .exec();
    Err(format!("{}: {error}", erlexec.display()))
}

/// `potion-tour prepare <ebin>`: compiles the lib, the run-time modules and
/// tour_run.erl, once, when the server is built.
pub fn prepare(ebin: &Path) -> Result<(), String> {
    let io = |e: std::io::Error| format!("{}: {e}", ebin.display());
    std::fs::create_dir_all(ebin).map_err(io)?;
    let options = potion::Options { no_nif: true, beam_fallback: true, all_lib: true, ..Default::default() };
    let outputs = potion::compile_sources_with(vec![(PathBuf::from("prepare.potion"), "module Prepare { }".to_string())], &[], &options).map_err(|e| e.render())?;
    let work = ebin.join("forms");
    std::fs::create_dir_all(&work).map_err(io)?;
    let mut files = Vec::new();
    for o in outputs.iter().filter(|o| o.lib && !o.forms.is_empty()) {
        files.push(potion::write_forms(o, &work).map_err(io)?);
    }
    use potion::codegen as c;
    for (module, forms) in [
        ("Potion.keyed@", c::KEYED_FORMS),
        ("Potion.topic@", c::TOPIC_FORMS),
        ("Potion.extern@", c::EXTERN_FORMS),
        ("Potion.monitor@", c::MONITOR_FORMS),
        ("Potion.num@", c::NUM_FORMS),
        ("Potion.iface@", c::IFACE_FORMS),
        ("Potion.task@", c::TASK_FORMS),
        ("Potion.json@", c::JSON_FORMS),
        ("Potion.migrate@", potion::migrate::FORMS),
        ("Potion.repl@", potion::repl::FORMS),
    ] {
        let file = work.join(format!("{module}.abstr"));
        std::fs::write(&file, forms).map_err(io)?;
        files.push(file);
    }
    let runner = work.join("tour_run.erl");
    std::fs::write(&runner, include_str!("../runtime/tour_run.erl")).map_err(io)?;
    files.push(runner);
    let done = std::process::Command::new(erlang().join("bin/erlc")).arg("-W0").arg("-o").arg(ebin).args(&files).status().map_err(|e| format!("erlc: {e}"))?;
    if !done.success() {
        return Err("erlc failed".into());
    }
    std::fs::remove_dir_all(&work).map_err(io)
}

//! `potion release`: a package of the project that runs without Potion.
//!
//! The package is `<output>/release/<name>-<version>.tar.gz` in OTP's release
//! layout (`lib/App-Vsn`, `releases/Vsn`, `erts-Vsn`), made with OTP's
//! `systools` by `release/builder.escript`, plus:
//!
//! - `bin/<name>`: `start` (the application, in the foreground, as the
//!   node `<name>@localhost` on loopback, or with `--name name@ip [--port
//!   p]` a node other machines reach, on that address only), `run Module function args...`
//!   and `update <package>` (`release/potion_update.erl`, compiled into
//!   `releases/<vsn>/potion` with Potion.watch@ and Potion.migrate@, run
//!   with `releases/<vsn>/start_clean.boot`);
//! - `potion.toml` with only `[project]` and `[env]`: the `.env` files are
//!   read by the `potion_env` application (`release/potion_env.erl`), which
//!   starts before the project's own. `.env` files are never packed.
//!
//! With `--target linux-x64|linux-arm64`, the NIFs are built in a Docker
//! container and Erlang is taken from the `erlang` image of the same version.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::project::Project;

const BUILDER: &str = include_str!("release/builder.escript");
const POTION_ENV: &str = include_str!("release/potion_env.erl");
const POTION_UPDATE: &str = include_str!("release/potion_update.erl");
/// The version of the `potion_env` application of a release (see `build`).
pub const POTION_ENV_VSN: &str = "3.0.0";

/// A `--target`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Target {
    LinuxX64,
    LinuxArm64,
}

impl Target {
    pub fn parse(s: &str) -> Result<Target, String> {
        match s {
            "linux-x64" => Ok(Target::LinuxX64),
            "linux-arm64" => Ok(Target::LinuxArm64),
            _ => Err(format!("unknown target `{s}` (targets: linux-x64, linux-arm64)")),
        }
    }

    /// Docker's name for it.
    pub fn platform(self) -> &'static str {
        match self {
            Target::LinuxX64 => "linux/amd64",
            Target::LinuxArm64 => "linux/arm64",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Target::LinuxX64 => "linux-x64",
            Target::LinuxArm64 => "linux-arm64",
        }
    }
}

/// What goes into the package besides the Potion modules' beams.
pub struct Inputs<'a> {
    pub project: &'a Project,
    /// The output directory of the build: its `.beam` files (and, for the
    /// local machine, `.so` files) are the application's.
    pub out_dir: &'a Path,
    /// The NIF libraries to pack instead of `out_dir`'s (`--target`).
    pub nifs: Option<Vec<PathBuf>>,
    /// Code paths of Hex packages and Elixir (ebin directories).
    pub dep_paths: &'a [PathBuf],
    /// The Hex packages' application names.
    pub dep_apps: &'a [String],
    pub target: Option<Target>,
}

/// Makes the package; returns its path.
pub fn make(inputs: &Inputs) -> Result<PathBuf, String> {
    let p = inputs.project;
    fn io(what: &Path) -> impl Fn(std::io::Error) -> String + '_ {
        move |e| format!("{}: {e}", what.display())
    }
    let dir = p.output.join("release");
    let work = dir.join("work");
    if work.exists() {
        std::fs::remove_dir_all(&work).map_err(io(&work))?;
    }
    let ebin = work.join("lib").join(&p.name).join("ebin");
    std::fs::create_dir_all(&ebin).map_err(io(&ebin))?;

    if inputs.target.is_some() {
        native_packages(inputs.dep_paths)?;
    }
    // The application: the build's beams, and its NIFs. systools packs only
    // the modules of an ebin, so the NIFs go in with the extra files, next
    // to their modules (where their `on_load` looks).
    let extra = work.join("extra");
    let nif_dir = extra.join("lib").join(format!("{}-{}", p.name, p.version)).join("ebin");
    std::fs::create_dir_all(&nif_dir).map_err(io(&nif_dir))?;
    let mut modules = Vec::new();
    for entry in std::fs::read_dir(inputs.out_dir).map_err(io(inputs.out_dir))?.flatten() {
        let path = entry.path();
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if ext == "beam" {
            std::fs::copy(&path, ebin.join(entry.file_name())).map_err(io(&path))?;
            modules.push(path.file_stem().unwrap().to_string_lossy().to_string());
        } else if ext == "so" && inputs.nifs.is_none() {
            std::fs::copy(&path, nif_dir.join(entry.file_name())).map_err(io(&path))?;
        }
    }
    for nif in inputs.nifs.iter().flatten() {
        std::fs::copy(nif, nif_dir.join(nif.file_name().unwrap())).map_err(io(nif))?;
    }
    modules.sort();
    // The `priv` folders. Those of packages are the application's too, next
    // to its own, as their modules are: so `update` brings them, and their
    // versions do not count (`Application.priv` looks there).
    for (name, dir) in crate::deps::priv_dirs(p)? {
        let app = extra.join("lib").join(format!("{}-{}", p.name, p.version));
        let to = if name == p.name { app } else { app.join("packages").join(name) };
        crate::deps::copy_files(&dir, &to.join(crate::deps::PRIV))?;
    }
    let elixir = inputs.dep_paths.iter().any(|d| d.join("elixir.app").is_file()) && p.elixir;
    std::fs::write(ebin.join(format!("{}.app", p.name)), app_file(p, &modules, inputs.dep_apps, elixir)).map_err(io(&ebin))?;

    // potion_env, compiled here. Its version changes when the values of a
    // system made by an older Potion cannot go on in code made by this one
    // (2.0.0: struct values are native records, they were maps; 3.0.0: a
    // supervisor's child as a value is `{Name, Node}`, which older code
    // does not take, it was the name): `update`
    // between the two then needs a full restart. Every updater says so,
    // those of older releases too, as for any other application whose
    // version changed (`same_platform` in potion_update.erl).
    let env_ebin = work.join("lib").join("potion_env").join("ebin");
    std::fs::create_dir_all(&env_ebin).map_err(io(&env_ebin))?;
    let env_src = work.join("potion_env.erl");
    std::fs::write(&env_src, POTION_ENV).map_err(io(&env_src))?;
    let erlc = std::env::var("ERLC").unwrap_or_else(|_| "erlc".to_string());
    let status = Command::new(&erlc).arg("-o").arg(&env_ebin).arg(&env_src).status().map_err(|e| format!("could not run `{erlc}`: {e}"))?;
    if !status.success() {
        return Err("could not compile potion_env.erl".into());
    }
    std::fs::write(
        env_ebin.join("potion_env.app"),
        format!(
            "{{application,potion_env,[{{description,\"Sets the variables of the .env files of potion.toml\"}},{{vsn,\"{POTION_ENV_VSN}\"}},\
             {{modules,[potion_env]}},{{registered,[]}},{{applications,[kernel,stdlib]}},{{mod,{{potion_env,[]}}}}]}}.\n"
        ),
    )
    .map_err(io(&env_ebin))?;

    // Erlang: this machine's, or the target's from Docker.
    let otp_root = match inputs.target {
        None => local_otp_root()?,
        Some(t) => linux_otp(&dir, t)?,
    };
    let erts = erts_version(&otp_root)?;
    let otp = otp_version(&otp_root);

    // bin/<name> and the packaged potion.toml.
    let bin = extra.join("bin");
    std::fs::create_dir_all(&bin).map_err(io(&bin))?;
    let script = bin.join(&p.name);
    std::fs::write(&script, bin_script(p, &erts, &otp)).map_err(io(&script))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).map_err(io(&script))?;
    }
    std::fs::write(extra.join("potion.toml"), packaged_toml(p)).map_err(io(&extra))?;
    // The copy bin/<name> reads: each version has its own, so that `update`
    // brings a changed `[env]` (used from the next start).
    let version_dir = extra.join("releases").join(&p.version);
    std::fs::create_dir_all(&version_dir).map_err(io(&version_dir))?;
    std::fs::write(version_dir.join("potion.toml"), packaged_toml(p)).map_err(io(&version_dir))?;
    // `[application] sys_config`: releases/<vsn>/sys.config, read as the
    // VM boots.
    if let Some(f) = &p.sys_config {
        std::fs::copy(f, version_dir.join("sys.config")).map_err(io(f))?;
    }

    // `bin/<name> update`'s code: releases/<vsn>/potion.
    let tools = extra.join("releases").join(&p.version).join("potion");
    std::fs::create_dir_all(&tools).map_err(io(&tools))?;
    let update_src = work.join("potion_update.erl");
    std::fs::write(&update_src, POTION_UPDATE).map_err(io(&update_src))?;
    let status = Command::new(&erlc).arg("-o").arg(&tools).arg(&update_src).status().map_err(|e| format!("could not run `{erlc}`: {e}"))?;
    if !status.success() {
        return Err("could not compile potion_update.erl".into());
    }
    crate::write_runtime_modules(&["migrate@"], &[(crate::watch::MODULE, crate::watch::FORMS)], &work, &tools)?;

    let builder = work.join("builder.escript");
    std::fs::write(&builder, BUILDER).map_err(io(&builder))?;
    let file = dir.join(match inputs.target {
        Some(t) => format!("{}-{}-{}.tar.gz", p.name, p.version, t.name()),
        None => format!("{}-{}.tar.gz", p.name, p.version),
    });
    let escript = std::env::var("ESCRIPT").unwrap_or_else(|_| "escript".to_string());
    let output = Command::new(&escript)
        .arg(&builder)
        .arg(&p.name)
        .arg(&p.version)
        .arg(&work)
        .arg(&otp_root)
        .arg(if p.include_erlang { "true" } else { "false" })
        .arg(&file)
        .args(inputs.dep_paths)
        .output()
        .map_err(|e| format!("could not run `{escript}`: {e}"))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        let err = err.trim().trim_start_matches("error: ");
        return Err(format!("the release could not be made: {err}"));
    }
    Ok(file)
}

/// The application resource file of the release: like `potion build`'s for
/// an `[application]`, and one without a callback for a library.
fn app_file(p: &Project, modules: &[String], dep_apps: &[String], elixir: bool) -> String {
    let q = |s: &str| crate::codegen::atom(s);
    let mut apps: Vec<String> = vec!["kernel".into(), "stdlib".into(), "potion_env".into()];
    if elixir {
        apps.push("elixir".into());
    }
    apps.extend(dep_apps.iter().filter(|a| !apps.contains(a)).cloned().collect::<Vec<_>>());
    let callback = match &p.application {
        Some(sup) => format!(",{{mod,{{{},[]}}}}", q(&crate::codegen::beam_module(sup))),
        None => String::new(),
    };
    format!(
        "{{application,{},[{{description,\"{}\"}},{{vsn,\"{}\"}},{{modules,[{}]}},{{registered,[]}},{{applications,[{}]}}{callback}]}}.\n",
        q(&p.name),
        p.name.replace('"', ""),
        p.version.replace('"', ""),
        modules.iter().map(|m| q(m)).collect::<Vec<_>>().join(","),
        apps.iter().map(|a| q(a)).collect::<Vec<_>>().join(","),
    )
}

/// `[project]` and `[env]` only.
fn packaged_toml(p: &Project) -> String {
    let s = |v: &str| toml::Value::String(v.to_string()).to_string();
    let mut out = format!(
        "# Packaged by `potion release`: only [project] and [env].\n[project]\nname = {}\nversion = {}\n",
        s(&p.name),
        s(&p.version)
    );
    if p.has_env {
        let files: Vec<String> = p.env_file_names.iter().map(|f| s(f)).collect();
        out.push_str(&format!("\n[env]\nfiles = [{}]\n", files.join(", ")));
    }
    out
}

fn bin_script(p: &Project, erts: &str, otp: &str) -> String {
    format!(
        r#"#!/bin/sh
# {name}, packaged by `potion release` ({version}).
#   bin/{name} start                       start the application (foreground)
#   bin/{name} run Module function [args]  call a function, print its result
#   bin/{name} migrate                     apply the [sql] schema's new files
#   bin/{name} update <package> [--check] [--allow-restart] [--timeout <seconds>]
#                                          put another version into the running
#                                          system, keeping the servers' states
set -e
# In small letters: a variable of the environment that has the name of one
# here (`PORT`) would lose its value in the program.
root="$(cd "$(dirname "$0")/.." && pwd)"
name="{name}"
vsn="{version}"
erts_vsn="{erts}"
otp="{otp}"
application="{application}"
# After `update`, the version release_handler made permanent.
if [ -f "$root/releases/start_erl.data" ]; then
    read -r erts_vsn vsn < "$root/releases/start_erl.data" || true
fi
if [ -d "$root/erts-$erts_vsn" ]; then
    BINDIR="$root/erts-$erts_vsn/bin"
else
    # Packaged without Erlang (`include_erlang = false`): the machine's.
    if ! erl_root="$(erl -noshell -eval 'io:format("~s", [code:root_dir()]), halt().' 2>/dev/null)"; then
        echo "error: $name needs Erlang/OTP $otp (erts $erts_vsn), and \`erl\` is not found" >&2
        exit 1
    fi
    BINDIR="$erl_root/erts-$erts_vsn/bin"
    if [ ! -d "$BINDIR" ]; then
        echo "error: $name needs Erlang/OTP $otp (erts $erts_vsn); $erl_root has another version" >&2
        exit 1
    fi
fi
ROOTDIR="$root"
EMU=beam
PROGNAME=erl
POTION_ROOT="$root"
# The running version's potion.toml ([env] files); the one at the root is
# the first version's.
POTION_TOML="$root/releases/$vsn/potion.toml"
[ -f "$POTION_TOML" ] || POTION_TOML="$root/potion.toml"
export ROOTDIR BINDIR EMU PROGNAME POTION_ROOT POTION_TOML
boot="$root/releases/$vsn/start"
# `[application] sys_config`: read as the VM boots.
config=""
[ -f "$root/releases/$vsn/sys.config" ] && config="$root/releases/$vsn/sys"
# The node of a started system, `$name@localhost`: only on the loopback
# interface, with a random cookie in var/ (never on a command line). The VM
# reads it as $HOME/.erlang.cookie, so it runs with HOME=var until the
# distribution is up, then gets the real HOME back.
var="$root/var"
distribution() {{
    mkdir -p "$var"
    chmod 700 "$var"
    if [ ! -f "$var/.erlang.cookie" ]; then
        (umask 077 && od -An -N32 -tx1 /dev/urandom | tr -d ' \n' > "$var/.erlang.cookie")
    fi
    chmod 400 "$var/.erlang.cookie"
    # A running epmd is used as it is; otherwise one on loopback only.
    if ! "$BINDIR/epmd" -names > /dev/null 2>&1; then
        ERL_EPMD_ADDRESS=127.0.0.1 "$BINDIR/epmd" -daemon
    fi
    POTION_HOME="${{HOME:-}}"
    POTION_HAS_HOME="${{HOME+yes}}"
    HOME="$var"
    export POTION_HOME POTION_HAS_HOME HOME
}}
# Starts the node, or says why not.
start_node() {{
    printf "%s" "case erl_epmd:names(\"localhost\") of {{ok, Names}} -> lists:keymember(\"$name\", 1, Names) andalso begin io:format(standard_error, \"error: $name is already running on this machine (node $name@localhost)~n\", []), halt(1) end; _ -> ok end, case net_kernel:start('$name@localhost', #{{name_domain => shortnames}}) of {{ok, _}} -> ok; {{error, NodeWhy}} -> io:format(standard_error, \"error: the node $name@localhost did not start: ~tp~n\", [NodeWhy]), halt(1) end, case os:getenv(\"POTION_HAS_HOME\") of \"yes\" -> os:putenv(\"HOME\", os:getenv(\"POTION_HOME\")); _ -> os:unsetenv(\"HOME\") end, os:unsetenv(\"POTION_HOME\"), os:unsetenv(\"POTION_HAS_HOME\")"
}}
# `start --name shop@10.0.0.5 [--port 9100]`: a node other machines reach,
# listening on that address only (epmd too, when this starts it), with the
# cookie of ~/.erlang.cookie. Once the node is up, its name is kept in
# var/node, for `update` (which a start without --name takes away).
named() {{
    case "$1" in
        ?*@*.*.*.*) ;;
        *)
            echo "error: --name $1: give the node's name and this machine's IPv4 address, as in --name $name@10.0.0.5" >&2
            exit 1
            ;;
    esac
    node_name="${{1%%@*}}"
    ip="${{1#*@}}"
    old_ifs="$IFS"
    IFS=.
    set -- $ip "$2"
    IFS="$old_ifs"
    for octet in "$1" "$2" "$3" "$4"; do
        case "$octet" in
            ""|*[!0-9]*) echo "error: --name $node_name@$ip: \`$ip\` is not an IPv4 address (this machine's, as in 10.0.0.5)" >&2; exit 1 ;;
        esac
        if [ "$octet" -gt 255 ]; then
            echo "error: --name $node_name@$ip: \`$ip\` is not an IPv4 address (this machine's, as in 10.0.0.5)" >&2
            exit 1
        fi
    done
    ip_tuple="{{$1,$2,$3,$4}}"
    port_args=""
    if [ -n "$5" ]; then
        case "$5" in
            *[!0-9]*) echo "error: --port $5: give a port number, as in --port 9100" >&2; exit 1 ;;
        esac
        port_args="-kernel inet_dist_listen_min $5 -kernel inet_dist_listen_max $5"
    fi
    case "$node_name" in
        *[!A-Za-z0-9_-]*) echo "error: --name $node_name@$ip: a node's name is letters, digits, \`_\` and \`-\`" >&2; exit 1 ;;
    esac
    if [ ! -f "${{HOME:-}}/.erlang.cookie" ]; then
        echo "error: a node needs the cookie ~/.erlang.cookie of the user that runs it, the same on each machine of its nodes (mode 400); Erlang would make up one of its own" >&2
        exit 1
    fi
    mkdir -p "$var"
    chmod 700 "$var"
    if ! "$BINDIR/epmd" -names > /dev/null 2>&1; then
        ERL_EPMD_ADDRESS="$ip" "$BINDIR/epmd" -daemon
    fi
}}
# Starts the named node, or says why not: an epmd that does not answer on
# the node's address (one started for loopback only) would hide it.
start_named() {{
    printf "%s" "case gen_tcp:connect($ip_tuple, case os:getenv(\"ERL_EPMD_PORT\") of false -> 4369; EpmdPort -> list_to_integer(EpmdPort) end, [], 2000) of {{ok, EpmdSocket}} -> gen_tcp:close(EpmdSocket); {{error, _}} -> io:format(standard_error, \"error: the epmd that runs on this machine does not answer on $ip (it was started for loopback only, as by a start without --name), so other nodes would not find $node_name@$ip: stop it (epmd -kill) and start again~n\", []), halt(1) end, case erl_epmd:names(\"localhost\") of {{ok, Names}} -> lists:keymember(\"$node_name\", 1, Names) andalso begin io:format(standard_error, \"error: $node_name is already running on this machine~n\", []), halt(1) end; _ -> ok end, case net_kernel:start('$node_name@$ip', #{{name_domain => longnames}}) of {{ok, _}} -> ok; {{error, NodeWhy}} -> io:format(standard_error, \"error: the node $node_name@$ip did not start: ~tp~n\", [NodeWhy]), halt(1) end, ok = file:write_file(\"$var/node\", [\"$node_name@$ip\", 10])"
}}
# release_handler's list of releases, made on the first start (and read
# again by release_handler, which started without it).
releases() {{
    printf "%s" "case filelib:is_regular(\"$root/releases/RELEASES\") of true -> ok; false -> ok = release_handler:create_RELEASES(\"$root\", \"$root/releases\", \"$root/releases/$vsn/$name.rel\", []), ok = supervisor:terminate_child(sasl_sup, release_handler), {{ok, _}} = supervisor:restart_child(sasl_sup, release_handler) end"
}}
# Starts the application; `permanent` for `start`: the VM stops with it.
start_app() {{
    printf "%s" "case application:ensure_all_started('$name', $1) of {{ok, _}} -> ok; {{error, Why}} -> io:format(standard_error, \"error: application \\\`~s\\\` did not start: ~tp~n\", ['$name', Why]), halt(1) end"
}}
usage() {{
    echo "usage: bin/$name start [--name $name@<this machine's IPv4 address> [--port <port>]]" >&2
    echo "       bin/$name run Module function [erlang-term-args...]" >&2
    echo "       bin/$name migrate" >&2
    echo "       bin/$name update <package.tar.gz> [--check] [--allow-restart] [--timeout <seconds>]" >&2
    exit 1
}}
case "${{1:-}}" in
    start)
        shift
        node=""
        port=""
        while [ $# -gt 0 ]; do
            case "$1" in
                --name) [ $# -ge 2 ] || usage; node="$2"; shift 2 ;;
                --port) [ $# -ge 2 ] || usage; port="$2"; shift 2 ;;
                *) usage ;;
            esac
        done
        if [ "$application" != yes ]; then
            echo "error: $name is not an application (no [application] in its potion.toml): use \`bin/$name run\`" >&2
            exit 1
        fi
        if [ -n "$node" ]; then
            named "$node" "$port"
            exec "$BINDIR/erlexec" -boot "$boot" ${{config:+-config "$config"}} -noshell +pc unicode -kernel standard_io_encoding unicode \
                -kernel inet_dist_use_interface "$ip_tuple" $port_args \
                -eval "$(start_named), $(releases), $(start_app permanent)."
        fi
        if [ -n "$port" ]; then
            echo "error: --port goes with --name: a node without a name listens on loopback only" >&2
            exit 1
        fi
        distribution
        exec "$BINDIR/erlexec" -boot "$boot" ${{config:+-config "$config"}} -noshell +pc unicode -kernel standard_io_encoding unicode \
            -kernel inet_dist_use_interface "{{127,0,0,1}}" \
            -eval "$(start_node), file:delete(\"$var/node\"), $(releases), $(start_app permanent)."
        ;;
    run)
        shift
        [ $# -ge 2 ] || usage
        start=""
        if [ "$application" = yes ]; then start="$(start_app temporary),"; fi
        module="$1"
        function="$2"
        shift 2
        args=""
        for a in "$@"; do
            if [ -z "$args" ]; then args="$a"; else args="$args, $a"; fi
        done
        exec "$BINDIR/erlexec" -boot "$boot" ${{config:+-config "$config"}} -noshell +pc unicode -kernel standard_io_encoding unicode \
            -eval "$start io:format(\"~tp~n\", ['Potion.$module':'$function'($args)]), logger_std_h:filesync(default), halt()."
        ;;
    migrate)
        # The application's dependencies, not the application: only its
        # database entry starts.
        exec "$BINDIR/erlexec" -boot "$boot" ${{config:+-config "$config"}} -noshell +pc unicode -kernel standard_io_encoding unicode \
            -eval "application:load('$name'), {{ok, MigrateApps}} = application:get_key('$name', applications), [case application:ensure_all_started(MigrateApp) of {{ok, _}} -> ok; {{error, MigrateStart}} -> io:format(standard_error, \"error: application ~s did not start: ~tp~n\", [MigrateApp, MigrateStart]), halt(1) end || MigrateApp <- MigrateApps], {migrate}"
        ;;
    update)
        shift
        sasl="$(ls -d "$root"/lib/sasl-*/ebin | head -n 1)"
        # What an update stopped with Ctrl-C (`+Bd`) left behind.
        for work in "$var"/update-*; do
            kill -0 "${{work##*-}}" 2> /dev/null || rm -rf "$work"
        done
        # A node started with --name: by that name, with ~/.erlang.cookie.
        if [ -f "$var/node" ]; then
            read -r POTION_NODE < "$var/node"
            export POTION_NODE
            update_ip="${{POTION_NODE#*@}}"
            exec "$BINDIR/erlexec" -boot "$root/releases/$vsn/start_clean" -noshell +Bd +pc unicode -kernel standard_io_encoding unicode \
                -pa "$root/releases/$vsn/potion" -pa "$sasl" \
                -kernel inet_dist_use_interface "{{$(echo "$update_ip" | tr . ,)}}" \
                -eval "potion_update:main()" -extra "$root" "$name" "$vsn" "$@"
        fi
        if [ ! -f "$var/.erlang.cookie" ]; then
            echo "error: $name has not been started here (bin/$name start)" >&2
            exit 1
        fi
        HOME="$var"
        export HOME
        exec "$BINDIR/erlexec" -boot "$root/releases/$vsn/start_clean" -noshell +Bd +pc unicode -kernel standard_io_encoding unicode \
            -pa "$root/releases/$vsn/potion" -pa "$sasl" \
            -kernel inet_dist_use_interface "{{127,0,0,1}}" \
            -eval "potion_update:main()" -extra "$root" "$name" "$vsn" "$@"
        ;;
    *)
        usage
        ;;
esac
"#,
        name = p.name,
        version = p.version,
        application = if p.application.is_some() { "yes" } else { "no" },
        migrate = crate::MIGRATE_CALL.replace('"', "\\\""),
    )
}

fn local_otp_root() -> Result<PathBuf, String> {
    let erl = std::env::var("ERL").unwrap_or_else(|_| "erl".to_string());
    let out = Command::new(&erl)
        .args(["-noshell", "-eval", "io:format(\"~s\", [code:root_dir()]), halt()."])
        .output()
        .map_err(|e| format!("could not run `{erl}`: {e}"))?;
    Ok(PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()))
}

fn erts_version(root: &Path) -> Result<String, String> {
    std::fs::read_dir(root)
        .map_err(|e| format!("{}: {e}", root.display()))?
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_prefix("erts-").map(String::from))
        .max()
        .ok_or_else(|| format!("no erts in {}", root.display()))
}

/// `29.2.1`, from `releases/<major>/OTP_VERSION`.
fn otp_version(root: &Path) -> String {
    std::fs::read_dir(root.join("releases"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| std::fs::read_to_string(e.path().join("OTP_VERSION")).ok())
        .map(|v| v.trim().to_string())
        .next()
        .unwrap_or_default()
}

/// Erlang for `target`, the version of this machine's, from Docker's
/// `erlang` image; kept under `<output>/release/otp-<target>-<version>`.
fn linux_otp(dir: &Path, target: Target) -> Result<PathBuf, String> {
    let version = otp_version(&local_otp_root()?);
    if version.is_empty() {
        return Err("cannot tell this machine's Erlang/OTP version".into());
    }
    let cache = dir.join(format!("otp-{}-{version}", target.name()));
    if cache.join("lib").is_dir() {
        return Ok(cache);
    }
    let image = format!("erlang:{version}");
    let docker = |args: &[&str]| -> Result<String, String> {
        let out = Command::new("docker").args(args).output().map_err(|e| format!("could not run `docker` (is Docker installed and running?): {e}"))?;
        if !out.status.success() {
            return Err(format!("`docker {}` failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let id = docker(&["create", "--platform", target.platform(), &image])?;
    let tmp = dir.join(format!("otp-{}-{version}.tmp", target.name()));
    let _ = std::fs::remove_dir_all(&tmp);
    let copied = docker(&["cp", &format!("{id}:/usr/local/lib/erlang"), &tmp.to_string_lossy()]);
    let _ = docker(&["rm", &id]);
    copied?;
    std::fs::rename(&tmp, &cache).map_err(|e| format!("{}: {e}", cache.display()))?;
    Ok(cache)
}

/// `--target` cannot build Hex packages' own native code yet.
fn native_packages(dep_paths: &[PathBuf]) -> Result<(), String> {
    for ebin in dep_paths {
        let Some(app) = ebin.parent() else { continue };
        let native = std::fs::read_dir(app.join("priv")).into_iter().flatten().flatten().any(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            n.ends_with(".so") || n.ends_with(".dylib") || n.ends_with(".dll")
        });
        if native {
            let name = app.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            return Err(format!(
                "Hex package `{name}` has native code of its own, which `--target` cannot build yet: \
                 build the release on the target machine (`potion release` without `--target`)"
            ));
        }
    }
    Ok(())
}

//! What a visitor's program may do: almost nothing.
//!
//! The server starts this binary again for every run (`potion-tour sandbox`),
//! and that process gives up its rights before it reads the program, so the
//! compiler works inside the sandbox too. In order:
//!
//! 1. a user of its own (one per slot), when the server runs as root;
//! 2. a new, empty folder, the only place it can write;
//! 3. limits on CPU time, memory, processes, open files and file sizes;
//! 4. Landlock: files outside the folder, Erlang and the system's libraries
//!    cannot be read, and nothing but Erlang can be started;
//! 5. seccomp: no sockets of any kind, no tracing, namespaces, mounts, ...
//!
//! The server adds a time limit, watches the memory in use, and afterwards
//! kills everything the user still runs ([`reap`]).

use std::path::{Path, PathBuf};

/// The first slot's user; slot `n` is `FIRST_UID + n`.
pub const FIRST_UID: u32 = 20_000;

/// The users [`reap`] runs as, also one per slot.
const FIRST_REAPER: u32 = 30_000;

const MB: u64 = 1024 * 1024;

fn os(what: &str) -> String {
    format!("{what}: {}", std::io::Error::last_os_error())
}

fn check(result: libc::c_int, what: &str) -> Result<(), String> {
    if result == 0 { Ok(()) } else { Err(os(what)) }
}

pub fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

/// Becomes the slot's user, for good.
fn become_user(uid: u32) -> Result<(), String> {
    unsafe {
        check(libc::setgroups(0, std::ptr::null()), "setgroups")?;
        check(libc::setresgid(uid, uid, uid), "setresgid")?;
        check(libc::setresuid(uid, uid, uid), "setresuid")
    }
}

/// The folder a slot's programs run in.
pub fn folder(slot: u32) -> PathBuf {
    std::env::temp_dir().join(format!("potion-tour-{slot}"))
}

/// Confines this process; gives the folder it may write to.
pub fn enter(slot: u32, erlang: &Path, ebin: &Path) -> Result<PathBuf, String> {
    unsafe {
        // Out of memory: these processes go first, never the server.
        let _ = std::fs::write("/proc/self/oom_score_adj", "1000");
        // Ends with the server.
        check(libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL), "PR_SET_PDEATHSIG")?;
        libc::umask(0o077);
    }
    if is_root() {
        become_user(FIRST_UID + slot)?;
        // Changing the user clears it.
        unsafe { check(libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL), "PR_SET_PDEATHSIG")? };
    }
    let home = folder(slot);
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir(&home).map_err(|e| format!("{}: {e}", home.display()))?;
    std::env::set_current_dir(&home).map_err(|e| format!("{}: {e}", home.display()))?;
    limits()?;
    unsafe { check(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0), "PR_SET_NO_NEW_PRIVS")? };
    files(&home, erlang, ebin)?;
    system_calls()?;
    Ok(home)
}

fn limits() -> Result<(), String> {
    let set = |resource, value: u64| {
        let limit = libc::rlimit { rlim_cur: value as _, rlim_max: value as _ };
        unsafe { check(libc::setrlimit(resource, &limit), "setrlimit") }
    };
    set(libc::RLIMIT_CPU, 10)?;
    // Memory each process may have, for what grows faster than the server
    // looks (runner.rs counts the whole run).
    set(libc::RLIMIT_DATA, 384 * MB)?;
    set(libc::RLIMIT_FSIZE, 4 * MB)?;
    set(libc::RLIMIT_NOFILE, 256)?;
    set(libc::RLIMIT_CORE, 0)?;
    set(libc::RLIMIT_MEMLOCK, 0)?;
    set(libc::RLIMIT_MSGQUEUE, 0)?;
    // Counted per user, so only when the slot has its own.
    if unsafe { libc::getuid() } >= FIRST_UID {
        set(libc::RLIMIT_NPROC, 64)?;
    }
    unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 10) };
    Ok(())
}

/// Whether the kernel has Landlock.
pub fn has_landlock() -> bool {
    // landlock_create_ruleset(NULL, 0, LANDLOCK_CREATE_RULESET_VERSION)
    unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, std::ptr::null::<u8>(), 0usize, 1u32) > 0 }
}

fn files(home: &Path, erlang: &Path, ebin: &Path) -> Result<(), String> {
    use landlock::*;
    let abi = ABI::V6;
    let err = |e: &dyn std::fmt::Display| format!("landlock: {e}");
    let run = AccessFs::from_read(abi);
    let read = run & !AccessFs::Execute;
    // Older kernels take what they know; the server warns when there is
    // no Landlock at all.
    let mut rules = Ruleset::default()
        .set_compatibility(CompatLevel::BestEffort)
        .handle_access(AccessFs::from_all(abi))
        .and_then(|r| r.handle_access(AccessNet::from_all(abi)))
        .and_then(|r| r.scope(Scope::from_all(abi)))
        .and_then(|r| r.create())
        .map_err(|e| err(&e))?;
    let mut allow = |path: &Path, access: BitFlags<AccessFs>| -> Result<(), String> {
        let Ok(fd) = PathFd::new(path) else { return Ok(()) };
        let access = if path.is_dir() { access } else { access & AccessFs::from_file(abi) };
        (&mut rules).add_rule(PathBeneath::new(fd, access)).map(|_| ()).map_err(|e| err(&e))
    };
    // (No `/bin`: a program cannot start a shell.)
    for dir in ["/lib", "/lib64", "/usr/lib", "/usr/lib64", "/usr/local/lib"] {
        allow(Path::new(dir), run)?;
    }
    allow(erlang, run)?;
    allow(ebin, read)?;
    for file in ["/etc/ld.so.cache", "/etc/localtime", "/usr/share/zoneinfo", "/dev/urandom", "/sys/devices/system/cpu"] {
        allow(Path::new(file), read)?;
    }
    allow(Path::new("/dev/null"), read | AccessFs::WriteFile)?;
    allow(home, AccessFs::from_all(abi) & !AccessFs::Execute)?;
    rules.restrict_self().map(|_| ()).map_err(|e| err(&e))
}

/// A seccomp filter that refuses these calls (with `EPERM`) and leaves the
/// rest: the BEAM needs many, and a new kernel or OTP version other ones.
fn system_calls() -> Result<(), String> {
    #[cfg(target_arch = "x86_64")]
    const ARCH: u32 = 0xc000_003e;
    #[cfg(target_arch = "aarch64")]
    const ARCH: u32 = 0xc000_00b7;
    const DENIED: &[libc::c_long] = &[
        // Network, and sockets between processes (`socketpair` stays: the
        // BEAM talks to its own helper with one).
        libc::SYS_socket,
        libc::SYS_connect,
        libc::SYS_bind,
        libc::SYS_listen,
        libc::SYS_accept,
        libc::SYS_accept4,
        // Other processes.
        libc::SYS_ptrace,
        libc::SYS_process_vm_readv,
        libc::SYS_process_vm_writev,
        libc::SYS_pidfd_open,
        libc::SYS_pidfd_getfd,
        libc::SYS_kcmp,
        libc::SYS_shmget,
        libc::SYS_shmat,
        libc::SYS_msgget,
        libc::SYS_semget,
        libc::SYS_mq_open,
        // The kernel's less travelled corners.
        libc::SYS_unshare,
        libc::SYS_setns,
        libc::SYS_mount,
        libc::SYS_umount2,
        libc::SYS_pivot_root,
        libc::SYS_chroot,
        libc::SYS_open_tree,
        libc::SYS_move_mount,
        libc::SYS_fsopen,
        libc::SYS_fsconfig,
        libc::SYS_fsmount,
        libc::SYS_fspick,
        libc::SYS_mount_setattr,
        libc::SYS_bpf,
        libc::SYS_perf_event_open,
        libc::SYS_userfaultfd,
        libc::SYS_io_uring_setup,
        libc::SYS_io_uring_enter,
        libc::SYS_io_uring_register,
        libc::SYS_add_key,
        libc::SYS_request_key,
        libc::SYS_keyctl,
        libc::SYS_init_module,
        libc::SYS_finit_module,
        libc::SYS_delete_module,
        libc::SYS_kexec_load,
        libc::SYS_personality,
        libc::SYS_open_by_handle_at,
        libc::SYS_name_to_handle_at,
        libc::SYS_acct,
        libc::SYS_swapon,
        libc::SYS_swapoff,
        libc::SYS_reboot,
        libc::SYS_quotactl,
        libc::SYS_fanotify_init,
        libc::SYS_vhangup,
    ];
    const NAMESPACES: u32 = (libc::CLONE_NEWUSER
        | libc::CLONE_NEWNS
        | libc::CLONE_NEWPID
        | libc::CLONE_NEWNET
        | libc::CLONE_NEWIPC
        | libc::CLONE_NEWUTS
        | libc::CLONE_NEWCGROUP) as u32;
    const LOAD: u16 = (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16;
    const EQ: u16 = (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16;
    const GE: u16 = (libc::BPF_JMP | libc::BPF_JGE | libc::BPF_K) as u16;
    const ANY_BIT: u16 = (libc::BPF_JMP | libc::BPF_JSET | libc::BPF_K) as u16;
    const RETURN: u16 = (libc::BPF_RET | libc::BPF_K) as u16;
    let op = |code, k, jt, jf| libc::sock_filter { code, jt, jf, k };
    let refuse = |errno: libc::c_int| op(RETURN, libc::SECCOMP_RET_ERRNO | errno as u32, 0, 0);
    // struct seccomp_data { int nr; __u32 arch; __u64 ip; __u64 args[6]; }
    let mut filter = vec![
        op(LOAD, 4, 0, 0),
        op(EQ, ARCH, 1, 0),
        op(RETURN, libc::SECCOMP_RET_KILL_PROCESS, 0, 0),
        op(LOAD, 0, 0, 0),
        // x86-64's second set of numbers (x32) for the same calls.
        op(GE, 0x4000_0000, 0, 1),
        refuse(libc::ENOSYS),
        // `clone3` keeps its flags in memory, which a filter cannot read;
        // libc then uses `clone`.
        op(EQ, libc::SYS_clone3 as u32, 0, 1),
        refuse(libc::ENOSYS),
    ];
    for &call in DENIED {
        filter.push(op(EQ, call as u32, 0, 1));
        filter.push(refuse(libc::EPERM));
    }
    filter.extend([
        op(EQ, libc::SYS_clone as u32, 0, 3),
        op(LOAD, 16, 0, 0),
        op(ANY_BIT, NAMESPACES, 0, 1),
        refuse(libc::EPERM),
        op(RETURN, libc::SECCOMP_RET_ALLOW, 0, 0),
    ]);
    let program = libc::sock_fprog { len: filter.len() as u16, filter: filter.as_mut_ptr() };
    unsafe { check(libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &program), "PR_SET_SECCOMP") }
}

/// Run as a process of its own after each program: kills whatever the
/// slot's user still runs (all of it at once, so nothing can outrun it) and
/// empties its folder.
pub fn reap(slot: u32) -> Result<(), String> {
    if is_root() {
        // Its real user is another one: this process can signal the
        // slot's, and they cannot signal it.
        let (own, user) = (FIRST_REAPER + slot, FIRST_UID + slot);
        unsafe {
            check(libc::setgroups(0, std::ptr::null()), "setgroups")?;
            check(libc::setresgid(own, user, own), "setresgid")?;
            check(libc::setresuid(own, user, own), "setresuid")?;
            // Every process this one may signal, except itself.
            libc::kill(-1, libc::SIGKILL);
        }
    }
    let home = folder(slot);
    // A program may take its own rights to its folders away.
    fn open_up(dir: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                open_up(&entry.path());
            }
        }
    }
    if home.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        open_up(&home);
        std::fs::remove_dir_all(&home).map_err(|e| format!("{}: {e}", home.display()))?;
    }
    Ok(())
}

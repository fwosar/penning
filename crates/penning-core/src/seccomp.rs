//! This is a deny list. Proton's own container has to create namespaces and
//! mounts inside the sandbox, so those calls stay available. The blocked ones
//! are kernel features that no game needs. 32-bit helpers run in the sandbox
//! too, so both syscall tables are covered.

use libc::{
    BPF_ABS, BPF_JEQ, BPF_JGE, BPF_JMP, BPF_K, BPF_LD, BPF_RET, BPF_W, SECCOMP_RET_ALLOW,
    SECCOMP_RET_ERRNO, sock_filter,
};

const ARCH_X86_64: u32 = 0xc000_003e;
const ARCH_I386: u32 = 0x4000_0003;
/// Set in the syscall number by the x32 ABI, which nothing here uses.
const X32_BIT: u32 = 0x4000_0000;

// Offsets into `struct seccomp_data`.
const NR: u32 = 0;
const ARCH: u32 = 4;
const SECOND_ARGUMENT: u32 = 24;

/// Terminal ioctls that push input into the controlling terminal or read from
/// it.
const TERMINAL_IOCTLS: [u32; 2] = [libc::TIOCSTI as u32, libc::TIOCLINUX as u32];

struct Table {
    refused: &'static [u32],
    /// Reported as not implemented, so callers use a fallback.
    absent: &'static [u32],
    ioctl: u32,
}

const X86_64: Table = Table {
    refused: &[
        libc::SYS_acct as u32,
        libc::SYS_add_key as u32,
        libc::SYS_bpf as u32,
        libc::SYS_clock_settime as u32,
        libc::SYS_delete_module as u32,
        libc::SYS_finit_module as u32,
        libc::SYS_init_module as u32,
        libc::SYS_ioperm as u32,
        libc::SYS_iopl as u32,
        libc::SYS_kexec_file_load as u32,
        libc::SYS_kexec_load as u32,
        libc::SYS_keyctl as u32,
        libc::SYS_open_by_handle_at as u32,
        libc::SYS_perf_event_open as u32,
        libc::SYS_quotactl as u32,
        libc::SYS_reboot as u32,
        libc::SYS_request_key as u32,
        libc::SYS_settimeofday as u32,
        libc::SYS_swapoff as u32,
        libc::SYS_swapon as u32,
        libc::SYS_syslog as u32,
        libc::SYS_uselib as u32,
        libc::SYS_vhangup as u32,
    ],
    absent: &[
        libc::SYS_io_uring_setup as u32,
        libc::SYS_io_uring_enter as u32,
        libc::SYS_io_uring_register as u32,
    ],
    ioctl: libc::SYS_ioctl as u32,
};

const I386: Table = Table {
    refused: &[
        51,  // acct
        286, // add_key
        357, // bpf
        264, // clock_settime
        404, // clock_settime64
        129, // delete_module
        350, // finit_module
        128, // init_module
        101, // ioperm
        110, // iopl
        283, // kexec_load
        288, // keyctl
        342, // open_by_handle_at
        336, // perf_event_open
        131, // quotactl
        88,  // reboot
        287, // request_key
        79,  // settimeofday
        115, // swapoff
        87,  // swapon
        103, // syslog
        86,  // uselib
        111, // vhangup
    ],
    absent: &[425, 426, 427], // io_uring_setup, io_uring_enter, io_uring_register
    ioctl: 54,
};

fn load(offset: u32) -> sock_filter {
    statement(BPF_LD | BPF_W | BPF_ABS, offset)
}

fn ret(action: u32) -> sock_filter {
    statement(BPF_RET | BPF_K, action)
}

fn errno(code: i32) -> sock_filter {
    ret(SECCOMP_RET_ERRNO | code as u32)
}

fn statement(code: u32, k: u32) -> sock_filter {
    sock_filter {
        code: code as u16,
        jt: 0,
        jf: 0,
        k,
    }
}

/// Runs the next `skip` instructions only if the comparison is true.
fn when(test: u32, value: u32, skip: usize) -> sock_filter {
    sock_filter {
        code: (BPF_JMP | test | BPF_K) as u16,
        jt: 0,
        jf: u8::try_from(skip).expect("a filter block fits a short jump"),
        k: value,
    }
}

fn block(table: &Table) -> Vec<sock_filter> {
    let mut code = vec![load(NR)];
    for &nr in table.refused {
        code.extend([when(BPF_JEQ, nr, 1), errno(libc::EPERM)]);
    }
    for &nr in table.absent {
        code.extend([when(BPF_JEQ, nr, 1), errno(libc::ENOSYS)]);
    }
    let mut ioctl = vec![load(SECOND_ARGUMENT)];
    for request in TERMINAL_IOCTLS {
        ioctl.extend([when(BPF_JEQ, request, 1), errno(libc::EPERM)]);
    }
    code.push(when(BPF_JEQ, table.ioctl, ioctl.len()));
    code.extend(ioctl);
    code.push(ret(SECCOMP_RET_ALLOW));
    code
}

pub fn program() -> Vec<sock_filter> {
    let mut native = vec![load(NR), when(BPF_JGE, X32_BIT, 1), errno(libc::ENOSYS)];
    native.extend(block(&X86_64));
    let compat = block(&I386);

    let mut code = vec![load(ARCH), when(BPF_JEQ, ARCH_X86_64, native.len())];
    code.extend(native);
    code.push(when(BPF_JEQ, ARCH_I386, compat.len()));
    code.extend(compat);
    code.push(errno(libc::ENOSYS));
    code
}

pub fn bytes() -> Vec<u8> {
    program()
        .iter()
        .flat_map(|i| {
            let [c0, c1] = i.code.to_ne_bytes();
            let [k0, k1, k2, k3] = i.k.to_ne_bytes();
            [c0, c1, i.jt, i.jf, k0, k1, k2, k3]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decide(arch: u32, nr: u32, second: u32) -> u32 {
        let code = program();
        let (mut at, mut accumulator) = (0, 0);
        loop {
            let i = code[at];
            at += 1;
            match u32::from(i.code) {
                c if c == BPF_LD | BPF_W | BPF_ABS => {
                    accumulator = match i.k {
                        NR => nr,
                        ARCH => arch,
                        SECOND_ARGUMENT => second,
                        other => panic!("unexpected load at {other}"),
                    }
                }
                c if c == BPF_RET | BPF_K => return i.k,
                c => {
                    let holds = if c == BPF_JMP | BPF_JEQ | BPF_K {
                        accumulator == i.k
                    } else {
                        accumulator >= i.k
                    };
                    at += usize::from(if holds { i.jt } else { i.jf });
                }
            }
        }
    }

    const EPERM: u32 = SECCOMP_RET_ERRNO | libc::EPERM as u32;
    const ENOSYS: u32 = SECCOMP_RET_ERRNO | libc::ENOSYS as u32;

    #[test]
    fn every_listed_call_is_refused_on_both_tables() {
        for (arch, table) in [(ARCH_X86_64, &X86_64), (ARCH_I386, &I386)] {
            for &nr in table.refused {
                assert_eq!(decide(arch, nr, 0), EPERM, "{arch:x} {nr}");
            }
            for &nr in table.absent {
                assert_eq!(decide(arch, nr, 0), ENOSYS, "{arch:x} {nr}");
            }
            for request in TERMINAL_IOCTLS {
                assert_eq!(decide(arch, table.ioctl, request), EPERM);
            }
            assert_eq!(decide(arch, table.ioctl, 0x5401), SECCOMP_RET_ALLOW);
        }
    }

    #[test]
    fn what_proton_needs_stays_allowed() {
        for nr in [
            libc::SYS_mount,
            libc::SYS_unshare,
            libc::SYS_clone,
            libc::SYS_clone3,
            libc::SYS_ptrace,
            libc::SYS_openat,
        ] {
            assert_eq!(decide(ARCH_X86_64, nr as u32, 0), SECCOMP_RET_ALLOW);
        }
    }

    #[test]
    fn other_abis_are_refused() {
        assert_eq!(decide(ARCH_X86_64, X32_BIT | 1, 0), ENOSYS);
        assert_eq!(decide(0xc000_00b7, 1, 0), ENOSYS);
    }
}

# vaultorno_inspect

The process inspector of [vaultorno](../vaultorno/README.md): given a
pidfd, it reports which executable that process runs (path, device, inode
and SHA-256) and every file it maps as code. It also refuses a process in
another PID or user namespace.

It is a part of vaultorno, not a general-purpose library. Its API serves
the `vaultorno` daemon and the `vaultorno inspect` mode, which runs as its
own system user with `CAP_SYS_PTRACE` and nothing else. It is kept in its
own crate, depending only on `rustix` and `sha2` and with `unsafe` code
forbidden, so a reviewer can see everything that privileged mode can reach
(vaultorno's `DESIGN.md`, §3 and §14).

Linux only. Rust 1.95 or later. MIT licensed.

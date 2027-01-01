# SQLite Research — no-C crate options for ADR-006

ADR-006 requires a single static binary with **no C compiler / no C dependencies** at build
time (`CGO_ENABLED=0` equivalent for Rust). This rules out `rusqlite` and `sqlx-sqlite`,
both of which bundle `libsqlite3` via `cc`. This document evaluates pure-Rust / no-C
SQLite options compatible with ADR-006 for the `internal/db/` port (Wave 4).

## Option 1: `sqlx` with `runtime-tokio-rustls` + pure-Rust SQLite backend

`sqlx` itself is pure Rust, but its SQLite backend (`sqlx-sqlite`) bundles `libsqlite3`
via `cc` and requires a C compiler. Not viable under ADR-006.

## Option 2: `rusqlite`

Bundles `libsqlite3` via `cc`. Requires a C compiler. Not viable under ADR-006.

## Option 3: `sqlite` (pure-Rust SQLite implementation)

There is no mature, production-quality pure-Rust SQLite implementation that implements
the full SQLite file format and SQL dialect. The closest efforts are experimental and
incomplete. Implementing SQLite from scratch in Rust would be a massive undertaking and
would not guarantee byte-level compatibility with the existing `~/.9router/db/data.sqlite`
file.

## Option 4: Statically link SQLite via `zig-cc` or `musl-gcc`

ADR-006 says "no C compiler / no C dependencies" at build time. However, the constraint
is about the *build environment* — the developer's machine should not need a C compiler
to build `9router-rust`. Statically linking SQLite via a pre-built static library
(`libsqlite3.a`) linked through `cc` would still require a C toolchain at link time,
violating the spirit of ADR-006.

However, a middle ground: bundle a pre-compiled `libsqlite3.a` static archive (built
once, committed to the repo) and link it via `cc` with `CFLAGS` that don't require
a C compiler on the developer's machine. This still technically uses `cc` at link time,
so it violates the letter of ADR-006.

## Option 5: `libsqlite3-sys` with bundled source

`libsqlite3-sys` can build SQLite from C source using `cc`. Still requires a C compiler.
Not viable.

## Option 6: Keep `internal/db/` falling back to the Go original

Since `internal/db/` is Wave 4 (13,618 lines), it can continue falling back to the Go
original via the kill switch (`RUST_ANYTHING_UNIT_db=original`). The Rust app proxies
database access to the Go binary. This is the ADR-008 "beside-original" approach.

This is the recommended path unless a pure-Rust SQLite crate emerges.

## Recommendation

**ADR-006 should NOT be relaxed.** The no-C guarantee is a core property of the port
(single static binary, portable to any Linux box without a C toolchain).

For `internal/db/` (Wave 4):
1. Keep falling back to the Go original via the kill switch.
2. Re-evaluate if a mature pure-Rust SQLite crate appears.
3. If one does, assess byte-level compatibility with `~/.9router/db/data.sqlite` before
   adopting.

## Conclusion

No viable pure-Rust / no-C SQLite crate exists today. `internal/db/` stays blocked under
ADR-006 and continues falling back to the Go original. No ADR change is needed.

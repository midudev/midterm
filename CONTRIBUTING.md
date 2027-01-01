# Contributing to Midterm

Thanks for helping. English and Spanish are both welcome in issues, pull requests and discussions. Code comments are in Spanish.

- **Bugs and ideas:** open an [issue](https://github.com/midudev/midterm/issues). For anything larger than a small fix, describe it there first so we can agree on the approach before you write code.
- **Security problems:** follow [SECURITY.md](SECURITY.md) instead of opening a public issue.

## Set up

You need Rust 1.90 or later and, for the web, relay and MCP tests, [Bun](https://bun.com) 1.5.0. The [Linux](docs/linux.md) and [Windows](docs/windows.md) guides list the system packages. The [development guide](docs/desarrollo.md) (in Spanish) explains the build profiles and what each file does.

```sh
cargo fast                                         # quick build in target/fast/midterm
cargo run --profile dev-fast                       # everyday build
(cd scripts/mcp && bun install --frozen-lockfile)  # once, before the tests
bun scripts/tests.js                               # Rust and Bun tests
```

## Before you open a pull request

- Run `cargo fmt --all`, `bun scripts/tests.js` and `cargo clippy --workspace --all-targets`.
- Add a test that fails without your change when it fixes a bug.
- The `midterm` crate forbids `unsafe`. Calls to system APIs go in `crates/ffi`, behind safe functions.
- Interface text goes in `crates/i18n`, in every supported language.
- If you change a manual in `docs/`, update both languages and run `./scripts/web.sh`.
- If you change dependencies, run `bun scripts/licenses.js` and commit the updated notices.
- Use [Conventional Commits](https://www.conventionalcommits.org), such as `fix(git): …`.

Say which systems you tested on. A change that affects one platform must still build on the others.

By contributing, you agree to license your work under the [GPL-3.0](LICENSE).

## En español

Puedes escribir las incidencias y los PR en español. Antes de empezar un cambio grande, cuéntalo en una incidencia. Los problemas de seguridad se comunican [en privado](SECURITY.md#informar-de-un-problema-de-seguridad). La [guía de desarrollo](docs/desarrollo.md) explica cómo compilar, probar y cómo está hecha la aplicación.

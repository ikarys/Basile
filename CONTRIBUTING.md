# Contributing

## Getting started

Prerequisites:

- Rust stable
- Node 24
- just
- Docker for the shared local Postgres
- the rango CLI: `cargo install --locked --git https://github.com/ikarys/rango-orm --tag v0.1.1 rango-orm-cli`
- gitleaks

Then run:

- `just hooks`
- `just dev`

## Branches

The project is trunk-based: `main` is always releasable and every change reaches it within a day or two.

- Branch from an up-to-date `main`, one change per branch (a fix, a feature slice), and keep it short-lived.
- Work that takes longer lands in small steps that each pass the checks; an unfinished feature stays unreachable from the UI until it is done, rather than living on a long branch.
- Merge into `main` as soon as the checks below and the CI pass, then delete the branch.

## Before opening a pull request

Run:

- `just lint`
- `just test`
- `just secrets`
- `just deny`

A database change comes with its generated migration.

## AI-assisted contributions

AI-assisted contributions are accepted with disclosure. Each AI-written commit ends with one `Assisted-by: <Tool>:<model>` line per tool. The contributor has read the whole diff and can explain it. The pull request template's Part B checklist is filled in: C1 disclosure, C2 read the diff, C3 tests and documentation updated, with the commands run and their result.

## Tests

A deleted, skipped, or weakened test needs its reason in the commit message. Security-relevant changes add a test and update the claims table in `SECURITY.md`.

## Dependencies

Check the crate on crates.io: exact name, established, current version. Note the check in the commit. Licences must pass `just deny`.

## Licence

Contributions are dual-licensed MIT OR Apache-2.0. By contributing, you agree that your contributions will be licensed under the MIT OR Apache-2.0 licence.

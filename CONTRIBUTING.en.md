# Contributing to Kotoyose

[日本語](CONTRIBUTING.md) | English

Kotoyose is maintained by very few people. Bug reports, fixes and documentation are all welcome. Only large changes need a word with us before you write them.

## Issues

- **Bug:** use the form. Include the version, the steps, what happened and what you expected. Search first.
- **Idea:** describe the problem you have, not only the solution. We may say no to a good idea, because every feature has to be maintained.
- **Vulnerability:** never in a public issue. Follow [SECURITY.md](SECURITY.md).

An issue without steps we can follow may be closed. Add the details and we will reopen it.

## Pull requests

**Send it right away:** bug fixes, documentation, typos and small improvements. No issue needed (up to about 10 files and 300 lines).

**Talk to us first:** new features, large changes to the UI or configuration, and anything over that size.

1. Open an issue with the problem and your idea, and wait until a maintainer adds the `accepted` label.
2. Open the pull request with `Fixes #123` in the description.

A pull request over that size without an `accepted` issue is closed automatically. Nothing is lost: once the issue is accepted, edit the description and it reopens. This does not apply to people who already have a merged pull request.

Not sure where to start? See [`good first issue`](https://github.com/waigoma-labs/kotoyose/labels/good%20first%20issue) and [`help wanted`](https://github.com/waigoma-labs/kotoyose/labels/help%20wanted). You need no permission for those; leave a comment when you start, so that two people do not do the same work.

To keep reviews possible:

- At most three open pull requests at a time. Finishing the first one is the fastest way to the next.
- One change per pull request. No drive-by refactoring, reformatting or dependency bumps.
- For a bug fix, add a test that fails without the change, or say how you checked it if a test is hard. For UI changes, add before and after screenshots.
- Pull requests with no answer to a review for 14 days may be closed.

Read the [AI policy](AI_POLICY.md) if you use AI in any part of the work.
Contributions are licensed under [Apache-2.0](LICENSE).

## Development

You need the Rust version in [Cargo.toml](Cargo.toml), a C/C++ toolchain and Node 22 (for the Console tests only).

```sh
cp config.example.yml config.yml   # then adjust connections and folders
./dev.sh                           # http://localhost:8000/admin/ui
```

| Path | What it holds |
| --- | --- |
| `crates/kotoyose-server` | HTTP API, administration, Child connections |
| `crates/kotoyose-runtime` | Claude, Codex, ACP and OpenAI-compatible drivers, isolation |
| `crates/kotoyose-storage` | PostgreSQL, session imports, secrets, API keys |
| `crates/kotoyose-protocol` | Types shared by the API, Host and Child |
| `crates/kotoyose-domain` | Configuration, validation, permission policies |
| `assets/console` | The web UI: plain ES modules, no build step |
| `child-app`, `desktop-app` | The Child for Windows and Linux, the Windows desktop app |

### Checks

All of the following must pass (the same as CI):

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
RUST_TEST_THREADS=1 cargo test --workspace
node --test tests/*.mjs 'assets/console/js/**/*.test.mjs'
scripts/public-tree.sh /tmp/kotoyose-public && python3 scripts/check-public.py /tmp/kotoyose-public
```

Install the pre-push hook once per clone so the leak check also runs before every push:

```sh
git config core.hooksPath scripts/hooks
```

### Hygiene

- Never commit real configuration, secrets, certificates or databases.
  `config.yml`, `.env` and `secrets.json` are ignored; commit only the `*.example` files.
- Use documentation addresses (`192.0.2.x`) and neutral paths (`/srv/...`) in examples,
  tests and documentation. A test value that must look like a private address goes in
  `release/public-fake-ips.txt`.
- Build secret-looking test values from pieces (`concat!`, string joins) so the leak check
  does not mistake them for real ones.

### Private notes

Maintainers keep design notes and operational material in a separate private repository,
cloned as `internal/` inside the working tree. `/internal/` is ignored here, so nothing in it
can be committed to this repository by accident.

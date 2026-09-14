# Contributing to FortuneCookie

Thanks for your interest. FortuneCookie is early — the architecture is drafted,
the specification is being carved into RFCs, and no reference runtime exists yet.
There is plenty of room to shape the project.

## Where to start

- **Specification work.** Read [`spec/README.md`](./spec/README.md) for the RFC
  index and current status. RFCs live in `spec/` as Markdown files.
- **WIT interfaces.** The standard interfaces live under `wit/`. Changes to the
  contracts here affect every runtime and component, so they land through RFC
  discussion.
- **Runtime work.** The reference verifier lives under `runtime/`. Language and
  implementation choices are open.
- **Components.** Reusable authorization components live under `components/`.

If you are not sure where a change belongs, open a GitHub issue describing what
you want to do and we'll route it.

## Ground rules

- **Discuss before you build for anything non-trivial.** An issue or discussion
  thread ahead of a large PR saves everyone time.
- **Small, focused pull requests.** One concern per PR.
- **Conventional Commits.** Commit messages follow the
  [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/) spec
  (e.g. `feat(spec): add FC-0003 manifest schema`).
- **Sign your commits** if possible (`git commit -s` for a DCO sign-off).

## Running CI locally

The repository is private for now, so GitHub-hosted runners are not the
authoritative CI. Run the workflows locally with
[nektos/act](https://github.com/nektos/act):

```sh
brew install act        # macOS; see act README for other platforms
make ci                 # runs .github/workflows/ci.yml against a container runner
make ci-list            # list the jobs act would run
make ci-lint            # run only the markdown lint job
```

`.actrc` in the repo root pins the runner image and forces `linux/amd64`
containers so behaviour matches the eventual public GitHub runners. Once the
repo goes public, `act` remains useful for pre-push verification but the
hosted runners become authoritative.

## RFC process

Specification changes follow a lightweight RFC process:

1. Open an issue proposing the change (or the new RFC number).
2. Draft the RFC as a Markdown file in `spec/` with status `Draft`.
3. Iterate in review.
4. Merge as `Draft` or `Experimental`. Status advances as implementations arrive
   and interoperability is demonstrated.

RFC statuses: `Draft`, `Experimental`, `Proposed`, `Accepted`, `Superseded`,
`Withdrawn`.

## Code of conduct

Be constructive. Assume good faith. If someone raises a concern, listen first.

## License

By contributing, you agree that your contributions are licensed under the
Apache License 2.0 (see [`LICENSE`](./LICENSE)).

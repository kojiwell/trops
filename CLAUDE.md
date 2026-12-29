# Working rules for trops

trops is a from-scratch redesign of [trops-legacy](https://github.com/kojiwell/trops-legacy) in Rust. These rules are for any AI or person who works in this repository.

## Where to start

- **What to do next:** the [Roadmap, issue #1](https://github.com/kojiwell/trops/issues/1). It holds the order of the work, the current status, and the questions that are still open.
- **The design:** `docs/book/src/design/`. Read the pages that an issue points to before starting on it.
- **Slides:** `docs/deck/index.html` shows the same decisions in short form.
- **Sample log:** `docs/examples/`. The book and a test both use it.
- **Build and test:** see `README.md`.

## Language

Write everything in English: documentation, code comments, examples, issues, pull requests and commit messages.

## Names

This repository is public. Do not include the names of products, customers, organizations or systems that someone uses at work. This covers everything listed under "Language", and also test data.

- Use neutral names in examples, such as `host1`, `user1` and `some-tool`.
- Check the changes, the commit message and the pull request text for such names before committing or publishing them.
- If you find one, tell the person you work with, but do not repeat the name in this repository, an issue or a pull request.

## How the work goes

1. Take one issue at a time, in the order of the Roadmap.
2. If the issue has a "To decide first" section, ask a person for the decision before writing code.
3. Create a branch from the latest `main`.
4. Make the change, with tests, and run the checks listed in `README.md`.
5. Commit, push, and open a pull request that says `Closes #N`.
6. Wait for the automated checks, and report the result. They run on Linux only, so also run the checks of step 4 on a Mac before opening the pull request.
7. Stop there. **A person decides when to merge.**

For a new version, name the branch `release/<version>`. The checks then also run on macOS (#96). Do not merge or publish the version until they pass there too. If no Mac was free, run the failed check again on GitHub.

## One host first

Make sure that trops works well on one host before starting on sharing between hosts.

## Design decisions

Sections marked "Decided" in the design are agreed. Do not change them without asking. When a new decision is made, update the design in the book.

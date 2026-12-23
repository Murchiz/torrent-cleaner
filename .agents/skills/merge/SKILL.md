---
name: merge
description: >-
  Merge requested Torrent Cleanup changes through GitLab. Invoke only when the
  user explicitly requests merging, not for review, preparation, passing checks,
  or skill installation.
disable-model-invocation: true
metadata:
  delta-action: land
---

# Merge Torrent Cleanup changes

An explicit merge request, including `/merge`, authorizes proceeding through
the merge. Do not ask for that authorization again. Pause for genuine blockers,
unclear scope or intent, or separate permissions needed to carry out the work.

## Prepare the change

1. Inspect refs, status, and the requested diff, including staged, unstaged, and
   relevant untracked files. Verify that `origin` is the Torrent Cleanup GitLab
   project (`Murchiz-Mur/torrent-cleaner`); do not publish through `local`. Use
   authenticated GitLab access to verify the default branch, applicable branch
   rules, approvals, pipeline requirements, merge method, and any merge train.
   Do not infer these from the local branch name or a CI file. If the project
   has no target branch yet, stop and report that it must be initialized.
2. Use an existing merge request for the requested change if appropriate;
   otherwise prepare a dedicated source branch against the verified target.
   Preserve unrelated edits and commits, and isolate the requested change if
   necessary. Stage only reviewed in-scope files. Use explicit messages and
   non-interactive Git operations; follow any applicable project contribution,
   signing, and submission requirements. Do not include credentials or unrelated
   files. Do not overwrite someone else's branch or force-push. If the source
   and target conflict, resolve the conflict when the intended result is clear
   and review the result for unrelated changes. Pause if intent is ambiguous or
   a safe resolution requires discarding work.
3. Push the source branch to `origin` and create or update the GitLab merge
   request targeting the verified branch. Use authenticated GitLab tooling
   available in the environment (GitLab API or `glab` if installed and
   authenticated); don't assume GitHub CLI works with GitLab or authentication
   is available. If access is unavailable, report the blocker without exposing
   or storing credentials.

## Verify and merge

1. For changes affecting the application, use Windows with Rust 1.94 or newer
   (`Cargo.toml`, `[package].rust-version`). Run `cargo build --release --locked`
   (the Windows build invocation in `README.md`; the package, release profile,
   and build dependencies are defined in `Cargo.toml`, and the UI build is wired
   in `build.rs`). Run `cargo test --locked` for application changes or narrow
   the Cargo test run to the affected tests when appropriate (`Cargo.toml`,
   `[dev-dependencies]`; test modules include `src/qbittorrent/tests.rs` and
   `src/torrent/parser.rs`). Keep local checks proportional for docs-only or
   workflow-only changes. If the current machine cannot run Windows checks, use
   an available Windows runner for the same revision; if none is available,
   report the verification gap and stop rather than substitute a Linux run.
2. Verify GitLab's effective CI configuration, including its configured file
   path. The repository's `gitlab-ci.yml` includes Auto DevOps and configures
   SAST and secret detection, but it is not the default `.gitlab-ci.yml`.
   Neither the file's presence nor a missing pipeline proves which jobs apply.
   Verify that all required checks have passed for the exact revision to be
   merged (including a merged-results or train revision where required), and
   that required approvals and other merge gates are satisfied. Pending,
   failing, missing, or unverifiable required checks are not success. Reverify
   after changes to the source or any change to the candidate under GitLab's
   rules.
3. Perform the merge through GitLab using the project's configured method and
   queue rules. Bind the merge request to the verified source SHA where the
   interface supports it; stop and reverify if it changes. If a merge train is
   required, enqueue through GitLab's gated workflow and verify the required
   train checks pass and GitLab completes the merge. Do not bypass failed
   checks, approvals, or protections, or push directly to the target branch.
4. Confirm GitLab reports the merge request as merged into the intended branch,
   and verify the resulting merge or squash commit is present on that branch
   as appropriate for the configured strategy. Report the merge request and
   result. If blocked or still pending, say that the changes have not merged
   and explain why.

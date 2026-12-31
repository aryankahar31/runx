# Contributor recruitment posts — drafts, not yet posted

These are **unposted drafts**. Each venue below needs an authenticated account
that the automation did not have, so nothing here has been submitted. Post them
yourself, or grant access and they can be submitted.

Read each venue's rules before posting. Notes on rules as of 2026-12-30 are
below each draft; they change, so re-check.

Do not cross-post the same text to several subreddits on the same day. That
reads as spam and is the fastest way to get the domain filtered.

---

## r/rust — "Who's hiring"-style contributor call

r/rust runs a recurring **"What's everyone working on this week"** thread and
has an explicit rule against self-promotion posts outside it. A standalone
"come contribute" post from a 4-star project will very likely be removed.
**Post in the weekly thread instead.**

> **runx** — a single static binary that runs a project with the exact runtime
> versions it declares, installing and verifying Node, Python, Bun, Go, Deno or
> Java on demand. No shell hook, no `PATH` mutation; it resolves from each
> vendor's own release index and verifies SHA-256 plus a Sigstore signature
> before anything is cached.
>
> v0.7.3 went out this week. I have labelled a few issues for newcomers if
> anyone wants a small Rust task: a CLI error-message fix where the desired
> output already exists in the sibling code path
> (aryankahar31/runx#93), and a CI/workflow bug with a full reproduction
> (aryankahar31/runx#90). Happy to review iteratively and take draft PRs early.
>
> https://github.com/aryankahar31/runx

**Rules check:** r/rust Rule 3 restricts self-promotion; the weekly thread is
the sanctioned place. Flair as appropriate. One post, no reposts.

---

## r/opensource — contributor call

r/opensource permits project posts that are genuinely seeking contributors,
but removes low-effort "star my repo" posts. Lead with what a contributor would
actually *do*.

> **Title:** runx (Rust, MIT) — small, well-scoped issues labelled for
> first-time contributors
>
> runx is a single static binary that runs any project with the exact runtime
> versions it declares — Node, Python, Bun, Go, Deno, Java — installing and
> verifying them on demand. No shell hook and no `PATH` mutation.
>
> I have just shipped v0.7.3 and written up a few tasks aimed at people who
> have not contributed before. Each one states the reproduction, the files to
> look at, what is explicitly out of scope, and the commands to run before
> opening a PR:
>
> - **Docs, no Rust needed** — the contributor guide assumes you already know
>   the repo. The specific gaps are enumerated: no fork workflow, the MSRV CI
>   job is undocumented, no repo tour. (#89)
> - **Small Rust fix** — the CLI gives a helpful hint when a flag is misplaced
>   one way but not the other. The wording you need already exists a few lines
>   away, and the test harness is in place. (#93)
> - **CI / shell, slightly larger** — the release checksum manifest has one
>   CRLF line ending, which breaks `shasum -c` for the Windows archive. Full
>   reproduction and two candidate fixes in the issue. (#90)
>
> It is a small project (4 contributors), so you will not be lost in a queue —
> I review quickly and am happy to take draft PRs early for feedback on the
> approach.
>
> https://github.com/aryankahar31/runx/labels/good%20first%20issue

**Rules check:** allowed when the post is a genuine contributor call with
specifics. Avoid posting the same week as any other runx post here.

---

## r/developersIndia — only if it fits an existing thread

This subreddit has strict self-promotion rules and dedicated weekly threads.
A standalone project post is likely to be removed. **Only post inside the
relevant weekly/showcase thread**, and keep it short:

> Shipped **runx** v0.7.3 this week — a single static Rust binary that runs a
> project with the exact Node/Python/Bun/Go/Deno/Java version it declares, no
> shell hook. Have labelled a couple of beginner-sized issues if anyone wants a
> first open-source PR, including one that needs no Rust at all:
> https://github.com/aryankahar31/runx/labels/good%20first%20issue

**Rules check:** verify the current self-promotion rule and find the active
showcase/weekly thread before posting. Do not post standalone.

---

## Rust Users Forum (users.rust-lang.org)

Use the **"Announcements"** category, which is the sanctioned place for
project posts. The forum dislikes pure marketing; frame it as a release note
plus a contributor call, and respond to replies.

> **Title:** runx 0.7.3 — run any project with the runtime versions it declares
>
> runx is a single static binary (MIT, Rust) that reads the runtime versions a
> project declares and runs it with exactly those, installing them on demand:
> Node, Python, Bun, Go, Deno and Eclipse Temurin Java.
>
> Design notes that may interest this crowd:
>
> - No shell hook and no `PATH` mutation. The binary builds an isolated `PATH`
>   for the child process only. Measured pre-child overhead is ~0.3 ms warm.
> - Versions resolve from each vendor's own release index with a 6-hour local
>   cache — no third-party version registry in the path. A weekly CI job checks
>   that claim against the vendors and fails if runx drifts.
> - Every download is verified by SHA-256, and release artifacts are signed
>   with Sigstore keyless and verified on install and self-update.
> - Archive extraction defends against three distinct escape classes
>   (traversal, writing through a planted symlink, escaping link targets).
>
> 0.7.3 is a maintenance release: it fixes a Java install that never worked on
> macOS (Temurin ships `.jdk` bundles, so the binary is under
> `Contents/Home/bin`), refuses HTTPS-to-cleartext redirect downgrades, and
> clears six dependency advisories.
>
> If anyone fancies a small Rust task, there are a couple labelled for
> newcomers: https://github.com/aryankahar31/runx/labels/good%20first%20issue
>
> https://github.com/aryankahar31/runx

**Rules check:** Announcements category. One topic, and stay to answer
questions — drive-by posts are poorly received.

---

## Honesty notes for whoever posts these

- runx has **4 contributors and 4 stars**. Do not imply a larger community.
- Do not claim runx is faster or better than mise, proto or asdf. The honest
  framing is the structural difference (no shell hook, vendor-direct
  resolution), not a performance win.
- The benchmark numbers are one-machine measurements and are documented as
  such in `docs/benchmarks.md`. Quote them with that caveat or not at all.
- Linux ARM64 and Windows ARM64 are built and released but have no automated
  install test. Do not present them as verified.

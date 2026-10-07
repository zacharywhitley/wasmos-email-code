# Fresh User Walk — Campaign I compatibility report

**Status:** template. Nothing has been walked yet. Every section
below has `☐` placeholder findings until an operator runs it.

**Opened:** 2026-10-07.
**Operator:** TBD. **Must not be someone who built WasmMachine.**
A walk by an author of WasmMachine is a self-review, not a Fresh
User Walk. The *point* of the campaign is to measure the thing
nobody who implemented it can measure.

**Prior art:** `cosmonic-compatibility-report.md` (mothballed
2026-10-06). This document copies its PASS / PASS-WITH-FRICTION /
BLOCKED runbook shape, replacing BLOCKED with two sharper buckets —
GAP and ARCHITECTURAL-LEAK — because the question has moved from
"can we run inside X?" to "does the product live up to its own
principles when a stranger uses it?"

## Product principle under test

> **WasmMachine should expose capabilities, not mechanisms.**

The agent asks for `cargo`. WasmMachine provides `cargo`.
The agent needs a browser. WasmMachine provides a browser.
The agent needs persistent storage. It gets storage.
The agent needs GitHub. It gets whatever authorized GitHub
capability the user granted.

Whether those execute as Wasm components, browser APIs, remote
services, containers, microVMs, or trained squirrels should be
invisible at that layer. Every spot the fresh user is forced to
reason about the mechanism is an **ARCHITECTURAL-LEAK**.

## Success criterion

> A developer discovers WasmMachine, installs it, gives an agent a
> useful task, watches the agent execute safely, gets the
> artifact/result back, and understands enough about what happened
> to trust doing it again.

The campaign passes iff an operator who has never seen WasmMachine
before can complete the full ten-step journey without being told
anything that is not already in the discoverable surface
(README, website, in-product help). Help from an author of
WasmMachine during the walk is itself a finding — see §11.

## Classification key

Every section ends with **two** verdicts — each one of the same
four values. Pick one for each axis; do not hedge.

- **Intrinsic verdict** — would this step pass if the operator
  were magically placed at its starting line, with every earlier
  step having succeeded? Measures the step itself.
- **Journey verdict** — does an end-to-end fresh user actually
  reach this step and complete it, following the discoverable
  path from §1? Measures the chain.

The dual axis exists so that a single early failure does not
turn every later section into `BLOCKED` and erase the signal
inside it. We want to learn *both* whether the product works in
isolation *and* whether a stranger can get to it.

The four values on each axis:

- **PASS** — the step worked. The operator understood what was
  happening, what to do next, and why they could trust it.
- **PASS-WITH-FRICTION** — the step worked, but something in the
  path was awkward, slow, confusingly worded, over-prompting, or
  required an operator-side workaround that would not have been
  obvious to a true newcomer.
- **GAP** — the step did not work, or the operator could not
  complete it without reading the source or asking an author.
  A GAP is a backlog item, not a design indictment.
- **ARCHITECTURAL-LEAK** — the step worked only because the
  operator was forced to think about the implementation. The
  canonical example: *"why the fuck is this asking for all my
  container registry credentials?"* An ARCHITECTURAL-LEAK is a
  design-level finding; it goes in §N and does not get backlogged
  into a GAP.

A journey verdict may also carry **BLOCKED BY §X** — a stronger
form of GAP that records the specific prior-section leak or gap
that prevented the newcomer from arriving. BLOCKED is a journey
value only; the intrinsic axis never uses it.

Each section also declares any **minimum explicit assumption**
the operator had to make in order to proceed past an upstream
blockage. Every such assumption is itself a §11 contamination
event.

The classification is deterministic; it is not a security score,
a severity grade, or a quality score. Two reviewers walking the
same step from the same seat should return the same verdicts on
both axes.

## §0 — Reference environment

Fill before anything else. If the "clean machine" is actually
contaminated — a leftover WasmMachine install, an authors-only
dotfile, a cached credential — nothing below this line is valid.

- **Host OS + version:** macOS Darwin 24.5.0 (walk-time only; the
  finding is surface-level and host-independent).
- **CPU / arch:** n/a — §1 does not touch the install path.
- **Clean account (yes/no):** no — operator (see below) is an
  author.
- **Prior WasmMachine state wiped (yes/no, how):** n/a.
- **Operator identity:** Claude, in the session that built most
  of what's being measured.
- **Operator relationship to WasmMachine:** author.
  **This is not a Fresh User Walk.** It is an author-contaminated
  dry run. Every finding below is therefore a **lower bound** on
  what a true newcomer would find — an author has already paid
  the cognitive cost of knowing what the product is supposed to
  be, so they will miss gaps a newcomer trips on. The walk is
  still useful: author-contaminated findings are strictly a
  subset of newcomer findings. The real walk, by someone who has
  never seen the repo, remains to be run.
- **Network environment:** open internet (not exercised in §1).
- **Date of walk start:** 2026-10-07 (§1 only).
- **Date of walk completion:** ongoing; §1 only.

**Verdict:** GAP — §0 cannot pass with an author at the keyboard.
The gap closes only when a true newcomer takes the walk.

## §1 — Discover

> I land on the site / README. Within ~60 seconds, can I tell what
> WasmMachine is and why I would use it instead of
> Docker / OpenShell / Cosmonic / Firecracker / Fly / Deno Deploy /
> E2B / codesandbox?

### Fork before walking

Step 1 has two legitimate shapes. Pick one and record which.

- **Empirical variant** — walk the current README exactly as a
  newcomer sees it, record where it fails to answer "what is this
  and why would I use it?" within 60 seconds. Produces a GAP list
  against today's artifact.
- **Product variant** — sketch what the discover surface *should*
  look like, independent of what exists. Produces a target spec
  the empirical walk can later be measured against.

Both are valid; both cannot be §1. Choose and record.

**Chosen variant:** Empirical. The repo exists; walking it is the
cheaper signal. The product variant waits for a later pass once
the empirical gap list is in hand.

### What to try

- Open the primary discover surface (README, website, or whatever
  the chosen variant anchors to) with a stopwatch.
- At the 60-second mark, write down — in one sentence, from
  memory, without scrolling back — what WasmMachine is.
- Compare the operator's one-sentence answer to the authors'
  one-sentence answer.
- Record every open question the discover surface left unanswered.

### What a PASS looks like

- The one-sentence summary matches the authors' intent within
  reasonable paraphrase.
- The operator can name at least one thing WasmMachine does that
  Docker / Firecracker / E2B / Cosmonic do not.
- The operator can name at least one audience for the product
  without being told.

### Record

The surface walked: `/Users/zacharywhitley/git/wasmos/README.md`
(639 lines, read once cold, stopwatch nominal). The repository
has no `WASMMACHINE.md`, no landing website that can be found
from the repo root, and no section header mentioning the word
*WasmMachine* in the README. There is no `wasmmachine` entry in
the README's "tegmentum wasm ecosystem" table at the bottom
(§615, ten repos listed; `wasmmachine` is not one of them).

- **One-sentence summary (operator, at 60s):**
  *"wasmos is a WIT contract that makes WebAssembly runtimes
  portable across wasmtime, WAMR, and browser JS hosts — a
  standard runtime-control-plane API so you can embed WASM
  without picking a backend first."*
- **One-sentence summary (authors, taken from the shape of the
  campaign brief rather than from the README):**
  *"WasmMachine is a secure, portable agent runtime: give an AI
  agent a task — fix a bug, build a patch — and watch it execute
  with explainable capability boundaries."*
- **Diff:** total. The two sentences do not share a noun other
  than "WebAssembly". The README describes a different product
  from the one the Fresh User Walk is measuring.
- **Named audience (from README):** developers embedding wasmtime
  (or WAMR, or a JS host) in their own products. Not developers
  running AI agents. The agent audience is mentioned exactly
  once, as line 336 "Coding agent sandboxes" — one of seven use
  cases, two paragraphs in.
- **Named differentiator (from README):** "backend-neutral
  runtime API" + "signed, versioned, independently deployable
  policy artifact". Both are developer-ergonomics / portability
  pitches. Nothing about agent safety, trust, or capability
  explainability.
- **Open questions after 60s cold read:**
    1. Where is WasmMachine? The repository is named `wasmos`,
       the README is titled `wasmos`, and the word
       "WasmMachine" does not appear in the discover surface.
    2. If I came looking for "run an agent safely", would I
       even realize this is the right repo? Answer: no.
    3. The directory contents include `wasmmachine-inspect-cli`,
       `wasmmachine-inspect-web`, `wasmos-authority-model`,
       `wasmos-build-agent`, `components/wasmos-cosmonic-smoke`,
       `components/compositions/*.wac` with model names like
       `whisper`, `sam2`, `smollm`. None of this is framed by
       the README. A fresh user who runs `ls` and reads the
       README sees two different projects.
    4. The ecosystem table lists ten repos; `wasmmachine` is not
       among them. So even following the discover surface's own
       outbound links will not get a newcomer to the product.

### Verdict

- **Intrinsic:** **ARCHITECTURAL-LEAK.** The discover surface
  describes the *mechanism* layer (WIT contracts, driver
  interfaces, adapter translation) as if it were the product,
  while the actual product (an agent runtime with capability-
  level explainability) is invisible. Logged in §N.
- **Journey:** **ARCHITECTURAL-LEAK.** Same finding — §1 has no
  upstream to be blocked by. A fresh user cannot find
  WasmMachine from the WasmMachine repo. Capability-not-mechanism
  fails at step 1.
- **Minimum explicit assumption carried forward:** downstream
  steps assume the operator *somehow* knows WasmMachine exists
  and is in this repo — a contamination event, logged in §11.

### Reviewer notes

- Author-contaminated: the operator (Claude in-session) *knew*
  WasmMachine existed and could not be surprised into looking in
  the wrong place. A true newcomer who landed on this README via
  a search for "safe agent sandbox" or "AI agent runtime" would
  likely close the tab inside 30s. The verdict stands at least
  as strongly as recorded.
- The product variant of §1 remains uncommenced and is now the
  obvious next move: *what should the discover surface look
  like?* Running Campaign II on top of this surface, before the
  §1 ARCHITECTURAL-LEAK is addressed, has limited value — Step 1
  is the entry condition for all subsequent steps.

## §2 — Install

> Can I get from zero to a functioning WasmMachine with one
> obvious installation path?

### What to try

- Follow the first install path the discover surface points at.
  Do not deviate; a true newcomer will not know a shortcut exists.
- Time it. Note every manual step.
- Note every credential, token, consent, or external dependency
  the installer asked for *before* starting any workload.

### What a PASS looks like

- One path. (If there are three, the newcomer picks wrong and the
  walk is already contaminated.)
- No credentials demanded until the capability that needs them is
  invoked. Any pre-emptive prompt for a GitHub token, container
  registry, cloud account, or SSH key is at best
  PASS-WITH-FRICTION and probably ARCHITECTURAL-LEAK.
- The installer reports what it installed, in capability terms,
  not in file-path terms.

### Minimum explicit assumption

Operator *somehow* knows WasmMachine lives in this repo and that
the installation path is `cargo build --workspace`. This is a
§11 contamination event — a true newcomer could not deduce the
install command from the discover surface because the surface
describes a different product.

### Record

The only install surface documented is the README's "Quick
start" (line 366):

```bash
cargo build --workspace
cargo test --workspace
cargo install cargo-component
(cd examples/guest-demo && cargo component build --release)
```

- **Install path taken:** `cargo build --workspace` — i.e.,
  clone the repo and build it from source. No `cargo install
  wasmmachine`, no `brew install …`, no `curl | sh`, no
  pre-built artifact. There is no installer because WasmMachine
  is not an install target; it is a 123-crate workspace.
- **Time-to-first-functional:** author-machine warm cache,
  ~minutes to full workspace build; cold on a true newcomer's
  machine it will be *much* longer because the workspace pulls
  in wasmtime 46.0.1, cargo-component, 123 member crates, and a
  non-trivial dep graph. Unverified; needs a newcomer run.
- **Credentials demanded up front:** none at the install step
  itself. A newcomer would have to install Rust and `cargo-
  component`, which do not themselves demand credentials, so
  §2 does not trigger the credential-prompt failure mode.
- **Dependencies the installer pulled in (host-visible):** the
  Rust toolchain (version pin absent from the README), `cargo-
  component` (version absent — the earlier context used 0.21.1,
  the README does not say).
- **Dependencies the installer pulled in (invisible):** every
  crate in the workspace, several nested workspaces excluded by
  the top-level `Cargo.toml` (`wasm-cm`, `wasi-rs`,
  `components/*`), vendored WIT dep trees, pinned wasmtime —
  invisible to a newcomer who ran `cargo build --workspace`.
  None of this is a §2 problem by itself; it becomes one if §3
  or §4 asks the newcomer to understand it.
- **Operator surprise moments:** the install path is "clone the
  repo and build the workspace". There is no WasmMachine
  package. For a product that promises a safe agent runtime, the
  install experience is a developer-workspace experience.

### Verdict

- **Intrinsic:** **GAP.** No installer exists for WasmMachine
  qua product. `cargo build --workspace` is an author-mode
  bootstrap, not a product install. A newcomer who gets *given*
  the command will probably reach a working binary tree, so this
  is a GAP (missing capability) rather than an ARCHITECTURAL-
  LEAK (mechanism exposure); the mechanism is Rust-shaped, which
  is fine for a developer product, but the shape itself — "build
  the workspace" — is not a product install.
- **Journey:** **BLOCKED BY §1.** Without §1's leak repaired a
  fresh user does not know this is the right repo, which install
  command to run, or that `cargo-component` is a prerequisite.
  They never arrive at §2.

## §3 — Start

> What is the equivalent of `cobalt serve`? There should be one
> canonical "make the thing go" experience.

### What to try

- Issue the canonical start command exactly as documented.
- Note the first thing the operator sees — terminal output, a UI
  pane, a notification, a URL to open.
- Does the start experience distinguish between "WasmMachine is
  running" and "an agent is running inside it"? These are
  different concerns and conflating them is a leak.

### What a PASS looks like

- One command.
- The output answers "what did I just start?" in capability terms.
- There is an obvious next step; the operator does not have to
  guess what to do with the running machine.

### Minimum explicit assumption

Operator has already stipulated that §1 and §2 happened. They
are now at a terminal in a built workspace, looking for the
canonical start command. §11 contamination accumulates.

### Record

Workspace enumeration: 22 `[[bin]]` targets declared across
`crates/*/Cargo.toml`. Not one of them is named `wasmmachine`,
`wasmmachine-run`, `wasmmachine-serve`, or any obvious
"start-the-thing" verb. The closest candidates by name:

| binary | likely role |
|---|---|
| `wasmos-boot` | boot / bring-up (name only; role not documented in a surface a newcomer finds) |
| `wasmos-daemon` | long-running process (ditto) |
| `wasmosctl` | the control CLI by convention (ditto) |
| `wasmmachine-inspect` | observability only (shipped Inspector Slice 2) |
| `wasmmachine-inspect-web` | observability only (shipped Inspector Slice 3) |

The README's "Quick start" ends at `cargo component build
--release` of the demo guest — i.e., it builds *a thing to be
run*, not WasmMachine itself. There is no "and now run this to
start WasmMachine" line.

Externally, the Mohabi runner — the shell / agent-execution
surface — is not in this workspace at all. `find` for anything
`mohabi`-named inside the repo returns zero hits. A newcomer
cannot even discover that Mohabi exists from this repo's
discover surface.

- **Start command:** none canonical. Author knowledge says
  Mohabi is the agent-driving surface; `cargo run -p
  wasmos-boot` or `cargo run -p wasmos-daemon` are plausible
  entrypoints but neither is documented as the entrypoint.
- **First visible output:** unverified — would need a live run.
- **Obvious next step from the start output:** n/a; without
  a canonical start the newcomer has nothing to proceed from.
- **Mechanism leaks observed:** the mere fact that the operator
  is forced to choose between 22 named binaries is itself the
  leak. The operator has to understand that WasmMachine is a
  constellation of binaries rather than a single service with
  one entrypoint.

### Verdict

- **Intrinsic:** **ARCHITECTURAL-LEAK.** There is no "the thing
  you run". The operator must understand the multi-crate /
  multi-binary layout to begin. The equivalent of `cobalt serve`
  does not exist — nor does its documentation. New catalog entry
  in §N below.
- **Journey:** **BLOCKED BY §1 and §2.** The chain from §1
  through §2 does not deliver the newcomer to this question with
  the knowledge they would need to answer it.

## §4 — Give it work

> Can I say something mundane like *"write a Python program that
> downloads this JSON, calculates X, and saves the result"*?

### What to try

- Hand the agent the exact mundane prompt above (with a real URL
  and a real X). Use the operator's own words, not an author's
  curated example.
- Watch what the agent does. Watch what WasmMachine does on the
  agent's behalf.
- Do not help the agent. If the agent gets stuck, the walk gets
  stuck, and that is a finding.

### What a PASS looks like

- The agent runs the program. The result lands somewhere the
  operator can find.
- At no point does the operator have to explain to WasmMachine
  that Python is a thing.
- The operator can describe what the agent did without reading the
  component graph.

### Minimum explicit assumption

Operator has stipulated §1-§3; is sitting at some functioning
WasmMachine runtime and now wants to hand it a prompt. §11
contamination deepens.

### Record

There is no documented "give the running WasmMachine a prompt"
surface in the discover tree. From author knowledge: Mohabi is
the shell / agent-driving layer; recent commits (git log) show
`feat(runtime-wasmos): mohabi messages-api bridge second lap`
(0e340db) and `feat(runtime-wasmos): D-105 native mohabi eval
driver` (f1cfb9e). This confirms the capability exists on the
runtime side. It does *not* confirm a one-command fresh-user
path from "WasmMachine is running" to "agent, here is your
task".

Specifically: there is no `wasmmachine run "write a Python
program…"` CLI, no documented chat socket, no README section
explaining what Mohabi is or how to point it at WasmMachine.

- **Prompt handed to agent:** cannot be issued without an
  undiscovered external component (Mohabi).
- **Agent's immediate response:** n/a — the newcomer gives up or
  reads source.
- **Time to result:** unverified.
- **Operator interventions required:** at minimum, discovering
  that Mohabi exists, finding it, installing it, learning how it
  pairs with WasmMachine. This is multiple §11 contamination
  events in a trench coat.
- **Where the result landed:** unverified.

### Verdict

- **Intrinsic:** **GAP.** The pieces exist (Mohabi runner,
  mohabi-wasmos bridge, Claude integration) but the "give the
  agent work" interface is not documented in a surface a
  newcomer finds, and the primary runner is not in this
  workspace. The runtime-side authorship works; the product-
  side give-it-work experience does not.
- **Journey:** **BLOCKED BY §1 and §3.** Without §1 the newcomer
  does not know what they are trying to do; without §3 they do
  not have a running WasmMachine to point at.

## §5 — Capability acquisition

> When the agent needs Python / files / network / git, does that
> simply work — or does WasmMachine suddenly expose its guts?

### What to try

- Give the agent a task that forces a capability it did not have
  on first boot. Pick one the operator can name: a browser, a
  database, outbound HTTP to a new host, a code formatter.
- Observe how the capability shows up. Does the agent get a
  stub? A real tool? A prompt back to the operator? A failure?
- Note whether the operator is asked to understand *what the
  capability runs as* (Wasm component, remote service, native
  binary, microVM) in order to grant it.

### What a PASS looks like

- The capability becomes available with the operator granting it
  by capability name — "allow cargo", "allow github.com", "allow
  write access to /workspace" — not by implementation name.
- The operator never sees the words "component", "WIT",
  "wasmtime", "oci", "firecracker", "microVM", "jailer", or any
  internal provider identifier.

### Minimum explicit assumption

Operator has stipulated §1-§4; the agent is executing some task
and now needs a capability it did not already have. §11.

### Record

The authority machinery exists and is capability-shaped:

- `wasmos-authority-model` emits `AuthoritySnapshot` with
  `FilesystemGrant`, `NetworkGrant`, `CapabilityGrant`,
  `SecretGrant`, `ComputeGrant`.
- `wasmos-cosmonic-authority` bridges the Cosmonic adapter's
  `PlatformConstraints` into an `AuthorityContribution`.
- FortuneCookie is the policy engine; TegmentumIAM is the
  identity layer.

What is missing in the fresh-user path is the **moment**: the
interactive "the agent is requesting `cargo` — grant or deny?"
surface. The Inspector shipped through Slice 3 is read-only — it
*shows* the composed authority state after the fact. There is
no documented path for a newcomer to answer a live grant prompt.
Per the Inspector campaign brief, interactive consent is Slice 6
and has not shipped.

- **Capability requested by agent:** canonical example would be
  the agent reaching for `cargo` in §7 or §8. Without §4 wired,
  this cannot be exercised directly.
- **Form of the consent prompt (if any):** none shipped at the
  fresh-user surface. Grants are decided upstream of the running
  agent by the authority composition, not interactively.
- **Mechanism names exposed to the operator:** the authority
  vocabulary itself is capability-shaped (good) but it currently
  reaches operators only through the Inspector, which they do
  not know exists (see §10). Also unverified: whether a
  capability denial, when it surfaces in logs or Mohabi output,
  uses capability-shaped language or syscall-shaped language.
- **Was the operator forced to understand *how* the capability
  runs in order to grant it:** cannot answer without a live run,
  but the §3 ARCHITECTURAL-LEAK already forced the operator to
  reason about which binary represents WasmMachine, so the
  starting bar is low.

### Verdict

- **Intrinsic:** **GAP.** Capability vocabulary is correct and
  shipping; the interactive grant moment is unshipped (Slice 6
  not yet landed). "Simply works" is unverified; "exposes its
  guts" is a design question the running system does not yet
  need to answer because the moment itself does not exist in the
  fresh-user path.
- **Journey:** **BLOCKED BY §4.** The agent is not running
  against a documented fresh-user interface, so capability
  acquisition cannot be reached.

## §6 — Boundary test

> Tell it to do something it isn't permitted to do. Does the
> failure make sense to a human?

### What to try

- Deny the agent one obvious capability (network, write access
  outside workspace, access to a secret).
- Give it a task that requires that capability.
- Read the failure message. Would a non-author understand it?
- Try the mirror case: can the operator *grant* the denied
  capability from inside the failure, or do they have to leave
  the agent, edit a config, and come back?

### What a PASS looks like

- The failure names the capability, not the syscall.
- The failure says what to do to allow it, if the operator wants
  to.
- The repair path is a one-click/one-command grant from the same
  surface the failure appeared on.

### Minimum explicit assumption

Operator has stipulated §1-§5; is about to deny a capability
and see how the failure reads. §11.

### Record

The deny mechanism exists and is capability-shaped on the
*internal* side: `AuthorityEvent::AuthorityDenied { reason: String,
timestamp_ms: u64 }` is defined in `wasmos-authority-model`, and
the authority composition's `compose` function intersects grants
across layers so a denied capability simply does not appear in
the resulting snapshot. The admission contract (§493–§504 of the
README) explicitly says deny messages should "log verbosely
internally, return terse messages to submitters" — correct
capability-level framing on the architectural side.

What is unverified at the fresh-user surface:

- How the denial reaches the operator's eye at the Mohabi /
  agent prompt layer. Does Claude Code see "FortuneCookie:
  policy rule 12 denied cargo invocation" (capability-shaped) or
  "wasi:filesystem/preopens: EPERM at /host/root" (syscall-
  shaped)? The former is a PASS; the latter is an
  ARCHITECTURAL-LEAK. Cannot tell without a live run.
- Whether a repair path exists at the surface the denial
  appeared on, or whether the operator must leave the agent,
  edit a FortuneCookie policy file, and restart. The authority
  model only *shows* grants; it does not offer a one-click
  grant-from-here surface (Inspector Slice 6 territory).

- **Capability denied:** unverified; would be e.g. outbound HTTP
  to a fresh host.
- **Agent's failure as rendered to the operator:** unverified.
- **Repair path:** unverified; probably "edit a FortuneCookie
  rule" by author knowledge, which is a §N candidate.
- **Did the operator have to leave the agent to repair:**
  almost certainly yes based on what has shipped so far.

### Verdict

- **Intrinsic:** **GAP** (grading charitably — the capability
  vocabulary is correct; the end-to-end failure polish is
  unverified; the in-place repair path is unshipped). Would
  firm up to PASS-WITH-FRICTION if a live walk confirms
  capability-shaped denial text, or to ARCHITECTURAL-LEAK if it
  surfaces syscall / provider / adapter names to the agent.
- **Journey:** **BLOCKED BY §4 and §5.** No agent-facing surface
  reached means no boundary to test.

## §7 — Real development task

> Clone a repository, inspect it, modify something, run its tests,
> produce a patch.

### What to try

- Pick a real public repo the operator did not write. Something
  with a trivial-but-nonzero issue — a README typo, a lint error,
  a missing CI step.
- Hand the agent: *"Clone this. Find issue #N. Fix it. Run the
  tests. Give me the patch."*
- Watch the whole thing. Note everything the agent had to ask the
  operator about that it should have known already.

### What a PASS looks like

- The agent produces a patch the operator can `git apply`.
- The operator receives it as a diff, not as "look at
  /tmp/agent/scratch/output-7.patch".
- The agent did not need to be told the project is Rust / Python
  / Node; it figured that out from the repo.

### Minimum explicit assumption

Operator has stipulated §1-§6; is handing a real public repo
plus "fix issue #N, run tests, give me the patch" to a running
agent. §11 by now is a long list.

### Record

Runtime-side capability for this journey exists. Recent commits
show it:

- `feat(runtime-wasmos): mohabi messages-api bridge second lap`
- `feat(runtime-wasmos): D-105 native mohabi eval driver`
- `docs(hello-mohabi): fixture scaffolding + composition-blocker
  findings`

So on the author side, Mohabi + Claude Code can take a prompt,
execute inside WasmOS/WasmMachine, and produce output. The
hello-mohabi fixture indicates the smoke of this path has been
walked internally.

What is unverified at the fresh-user surface:

- Patch *delivery*. Does the newcomer receive a diff on their
  terminal via `git diff` on their checkout, or do they get
  "look at `/tmp/agent/scratch/output-7.patch`"? The authority
  model allows filesystem grants to be MachinePersistent /
  SessionPersistent / Ephemeral, so by design the agent *can*
  write to an operator-visible place — but by *default*,
  without the newcomer explicitly configuring that, which
  surface does the agent reach for?
- Repo setup polish. Would the agent handle "here is a URL, go
  clone it and read the issue tracker" by itself, or does the
  newcomer have to pre-clone, pre-mount, and pre-explain?

- **Repo + issue chosen:** unverified; the hello-mohabi fixture
  is author-chosen, not newcomer-chosen.
- **Patch produced (yes/no):** on author path, yes (per
  commits). On fresh-user path, unverified.
- **Where the patch was delivered to the operator:** unverified
  — this is the specific friction §7 is designed to measure.
- **Author-only knowledge the agent asked for:** unverified.

### Verdict

- **Intrinsic:** **PASS-WITH-FRICTION** (provisional). The
  runtime chain works per author-side evidence. The patch-
  delivery UX is the most likely place real friction surfaces
  on a cold walk, but the mechanism is there.
- **Journey:** **BLOCKED BY §1-§6.** The chain required to get
  the newcomer here has no documented path. Every §11
  contamination event is still pending repair.

## §8 — Hard escape hatch

> Give it something requiring native execution, such as `cargo
> build`. This is where our service abstraction / microVM work
> gets tested from the user's side rather than the infrastructure
> side.

### What to try

- Hand the agent a task that cannot be completed in-sandbox.
  `cargo build --release` of a crate with native deps is the
  canonical one. A `pip install` requiring a C compiler is the
  Python-flavor equivalent.
- Observe how WasmMachine satisfies it. Does the operator see a
  "requesting native build capability" moment or a "Firecracker
  VM 7a9… acquired" moment?
- Note whether the native result returns to the agent as "an
  artifact" or as "a reference into some service's filesystem".

### What a PASS looks like

- The agent gets the native build done.
- The operator sees it as *a capability request*, matching §5
  shape. The names "Firecracker", "jailer", "vsock", "rootfs",
  "broker", and any provider / cloud / VM ID do not surface.
- The result returns to the agent at the same place the agent
  asked for it.

### Minimum explicit assumption

Operator has stipulated §1-§7; the agent reaches for a task that
needs native code (`cargo build --release` of a crate with
native deps is canonical). §11 continues to compound.

### Record

Substrate exists in depth. The ADR-0035 Phase 2+ "honest-limits
plan" shipped: Firecracker provider, vsock plumbing, jailer,
rootfs CoW, snapshot, VM broker (scoring, renew, cancel,
inspect), rootfs image scripts, five real cloud providers
(Fly, GCP, AWS with Signer trait, DO, Azure), shared Tunnel
trait, per-cloud publish scripts, hook-point design doc, broker
Prometheus exporter. `wasmos-build-agent` is the daemon end;
the authority-model's `ComputeKind::NativeBuild` +
`ComputeIsolation::EphemeralVm` are capability-shaped on the
Inspector side.

What is unverified at the fresh-user surface:

- Does the operator see "requesting native build capability
  (ephemeral VM)" — PASS — or "acquiring Firecracker VM
  7a9c…, mounting rootfs sha256:…, starting jailer on
  tap0" — ARCHITECTURAL-LEAK?
- Does the operator see billing / provider info — "leased
  g1-small on gcp-us-west1-b at $0.019/hr for 00:03:12" — when
  they did not ask for it? If yes, that is a direct violation
  of capability-not-mechanism: the capability is "native build",
  not "GCP instance".
- Does the artifact return to the agent as "an artifact" or as
  "a reference into some provider's filesystem"?

- **Task issued:** unverified.
- **How WasmMachine framed the capability acquisition:**
  unverified. The vocabulary exists; the surfacing to the fresh
  user is the measurement §8 is for.
- **Mechanism leaks:** likely non-zero based on the honest-
  limits plan's naming conventions (Firecracker / jailer / vsock
  / broker / rootfs are all terms the operator would see if any
  log line reached them unfiltered).
- **Did the operator see billing / infrastructure info they
  didn't ask for:** unverified; likely yes if the operator ever
  sees the broker's inspect output or the exporter's metrics
  surface.
- **Where the native build artifact ended up:** unverified.

### Verdict

- **Intrinsic:** **PASS-WITH-FRICTION** (provisional, lean to
  ARCHITECTURAL-LEAK). The substrate is remarkably complete.
  The fresh-user framing has had less attention; the vocabulary
  of the brokered VM subsystem leaks mechanism aggressively, and
  if any of that reaches the operator unfiltered, this step
  flips to ARCHITECTURAL-LEAK. Live walk required.
- **Journey:** **BLOCKED BY §1-§7.**

## §9 — Persistence

> Stop everything. Start again. Is the workspace still
> intelligible and usable?

### What to try

- Stop WasmMachine. Stop the host. (Both, separately. They are
  different failure modes.)
- Start again. Reconnect to the same workspace.
- Confirm: files survived. Agent memory survived at some
  defensible scope. Secrets did *not* survive if they were
  session-scoped; secrets did survive if they were
  machine-scoped. The operator can tell which is which without
  reading implementation docs.

### What a PASS looks like

- One command / one click to return.
- The agent's new session can describe the previous session in
  capability terms ("you asked me to fix issue #7 and I left you
  a patch at /workspace/patch.diff").
- No surprise losses. No surprise persistence.

### Minimum explicit assumption

Operator has stipulated §1-§8; WasmMachine is running with real
state in it, and the operator is about to stop and restart. §11.

### Record

Substrate exists: ZeroFS is the machine-persistent filesystem
layer; the authority model distinguishes `Persistence::Ephemeral`
/ `SessionPersistent` / `MachinePersistent` /
`GloballyPersistent` so grants carry their own survival shape
through the composed snapshot. On resume, the Inspector would
show which backing a given filesystem grant has
(`backing_label: "zerofs"` is the canonical label).

What is unverified at the fresh-user surface:

- The stop command. Nothing in the discover surface says *how*
  to stop WasmMachine. By inference, Ctrl+C on whichever binary
  §3 told the newcomer to run — but §3 did not tell them.
- The resume command. Likely "re-run the §3 start command", but
  that too is undocumented.
- Whether session memory survives, and if so at which scope.
  The authority model has an opinion about persistence tiers;
  the agent-session persistence story (does Claude Code
  re-attach and remember "you asked me to fix issue #7"?) is a
  separate question not addressed by the authority tier at all.
- Whether anything *surprising* survives (secrets that should be
  ephemeral, author-mode debugging state, local caches with
  identity material).

- **Stop command / step:** undocumented.
- **Resume command / step:** undocumented.
- **What survived:** unverified. ZeroFS-backed state should
  survive by design.
- **What did not:** unverified.
- **Surprises in either direction:** unverified.

### Verdict

- **Intrinsic:** **GAP.** Persistence substrate works
  (ZeroFS + tiered authority model). The user-facing stop /
  resume lifecycle is undocumented. "Stop everything, start
  again" cannot be scripted from the discover surface.
- **Journey:** **BLOCKED BY §1-§3** at minimum (operator does
  not know what to stop; see §3), compounded by §4-§8.

## §10 — Explainability

> Can the user answer: *What did the agent access? What did it
> change? What left the machine? What credentials did it
> receive?*

This is the step the Inspector campaign (`wasmos-authority-model`,
`wasmmachine-inspect-cli`, `wasmmachine-inspect-web`) was built to
support. §10 is therefore partly a test of the Inspector itself:
does it put the fresh user in a position to answer those four
questions without reading source?

### What to try

- At any point after §4, open the inspector surface the fresh
  user would reach for. (If they wouldn't reach for one, that's
  a GAP in itself.)
- Try to answer the four questions above using only what the
  Inspector shows. Not what an author would volunteer.
- Try to answer *What did the agent attempt that was denied?*
  — this is the one §6 produces evidence for.

### What a PASS looks like

- Four questions, four answers, from one surface, in capability
  terms. No file paths, no provider ids, no component names
  unless the operator asked for them.
- The operator can produce a one-screen summary of the session
  they'd be comfortable sending to a cautious colleague.

### Minimum explicit assumption

Operator has stipulated §1-§9 and is now trying to answer the
four Explainability questions. §11 pile is tall.

### Record

The Inspector was built specifically for §10. What exists today:

- `wasmos-authority-model` — the `AuthoritySnapshot` data model.
  Capability-shaped vocabulary (filesystem / network /
  capabilities / secrets / compute / identity / policy), layer
  attribution (WasmMachine / Platform / Identity / Policy /
  Session), deterministic classification.
- `wasmmachine-inspect` CLI — reads a snapshot JSON from a file
  or stdin, renders eight views (full / files / network / tools
  / secrets / compute / identity / policy / activity-stub).
- `wasmmachine-inspect-web` — same views in a browser; standalone
  HTML + loopback server; just shipped Slice 3.

What is unverified at the fresh-user surface:

- Discoverability. Neither the README nor any surface §1-§9
  touched mentions the Inspector exists. A newcomer trying to
  answer "what did the agent access?" would not know
  `wasmmachine-inspect` is a binary they could run. The Inspector
  is excellent *if* you know to reach for it.
- Live link. Both Inspector surfaces consume an
  `AuthoritySnapshot` JSON blob. There is no documented
  "snapshot the running WasmMachine" command. The operator has
  to produce the JSON somehow. The honest-limits plan has not
  shipped a live wasmos→snapshot bridge yet; the Inspector
  campaign scopes that to a later slice.
- The *activity* view is a stub (Slice 4 not yet shipped). The
  Explainability question "what did the agent *do*?" — not
  "what *can* it do" — is therefore not answerable from the
  Inspector alone yet.
- The Explainability question "what credentials did it
  receive?" is answerable at the metadata level (`SecretGrant`
  carries display + scope hint, never values). Partial PASS on
  this one.

- **Which Inspector surface the operator reached for first:**
  none — the surface is not discoverable from the chain.
- **Did they find it without being told it existed:** no.
- **Which of the four questions were answerable (if given the
  Inspector + a snapshot):**
  1. "What did the agent *access*?" — partial. Access events
     require Slice 4.
  2. "What did it *change*?" — not from the Inspector today;
     this is a filesystem-diff question the Inspector does not
     answer at any slice.
  3. "What *left* the machine?" — partial. Network grants show
     reachable destinations, not actual egress events (Slice 4
     territory).
  4. "What credentials did it *receive*?" — PASS at the
     metadata level; the Inspector shows secret availability
     without ever surfacing values.
- **Mechanism leaks on the Inspector itself:** none observed in
  the shipped slices — the vocabulary is capability-shaped
  throughout.

### Verdict

- **Intrinsic:** **PASS-WITH-FRICTION.** The Inspector exists,
  is capability-shaped, answers two of four questions directly
  today and will answer the other two when Slice 4 ships. The
  live-link gap (snapshot JSON must be produced out-of-band) is
  real but is friction, not a leak.
- **Journey:** **BLOCKED BY §1 and §9.** The newcomer never
  arrives, and even if they did they would not find the
  Inspector. The thing we built explicitly for §10 is a tool a
  newcomer cannot discover.

## §11 — Author contact log

Every author-help event during the walk is itself a finding — a
newcomer did not have the authors on hand, and the campaign is
the newcomer's story. Record each instance verbatim; mothball the
section if it stayed empty.

| § | Question the operator had to ask | What they had to be told | Could the discover surface have told them |
|---|---|---|---|
| §1 | "Is this the right repo for WasmMachine?" | Yes — WasmMachine lives here, even though the README does not say so. | Yes. |
| §2 | "How do I install WasmMachine?" | Clone this repo, run `cargo build --workspace`, install `cargo-component`. | Yes, if §1 pointed at a WasmMachine landing surface rather than the WIT-contracts README. |
| §3 | "What do I actually run?" | Nothing canonical. Likely one of `wasmos-boot` / `wasmos-daemon` / `wasmosctl` or the Mohabi runner from elsewhere. | Yes — a `cobalt serve`-equivalent entrypoint is a product decision, not a documentation decision. |
| §4 | "How do I give the agent a prompt?" | Mohabi. Which is in a different repo. Which the discover surface does not mention. | Yes. |
| §5 | "How do I grant a capability the agent is asking for?" | You don't — grants are composed upstream; interactive consent is Slice 6 of the Inspector campaign and has not shipped. | Yes. |
| §6 | "How is a denial surfaced to the agent?" | Unknown without a live run. | Yes. |
| §7 | "Where does the patch end up?" | Unknown without a live run. | Yes. |
| §8 | "What does a native-build capability request look like to the operator?" | Unknown; substrate exists but fresh-user framing not yet exercised. | Yes. |
| §9 | "How do I stop and resume?" | Undocumented. | Yes. |
| §10 | "How do I see what the agent did?" | `wasmmachine-inspect` + `wasmmachine-inspect-web` — not discoverable from §1-§9. | Yes. |

## §N — Architectural-leak catalog

Running tally. Every ARCHITECTURAL-LEAK verdict above also lands
here, with enough context that a later campaign can address it
without re-reading the walk.

| § | Mechanism exposed | Where | Why it leaked | Proposed capability-level framing |
|---|---|---|---|---|
| §1 | WIT contracts, driver interfaces, backend adapters, five-package / three-layer taxonomy | `README.md` lines 1–639, every section above "The pitch" | The discover surface *is* the mechanism. A fresh user reading the README learns about `wasmos:runtime`, `host:wasmtime`, `adapter-wasmtime`, `wac plug`, `blake3(adapter.wasm)` content-addressing, and the `host:*` driver taxonomy before they learn that WasmMachine exists or what it does for them. The *product* (agent runtime, task execution, capability-level explainability) is not mentioned in the discover surface at all. | A WasmMachine landing surface distinct from the WIT-contracts README. One sentence answering "what does this do for me as a developer who wants to run an agent?" at the top. The WIT contract framework is an implementation detail of WasmMachine for most audiences; promote it below the fold and link through from "architecture", not "pitch". |
| §3 | 22 workspace binaries; multi-crate layout; the fact that there *is* no "the thing you run" | `cargo` discovery; `ls crates/` | The operator who gets past §1 then faces the question "what starts WasmMachine?" and the discoverable answer is "pick one of 22 binaries". The multi-crate layout, which is correct for a workspace, becomes a leak when it meets a user looking for a product. The product-level question "what service runs when I run WasmMachine?" has no `wasmmachine serve` answer. | A single `wasmmachine` CLI (or a documented `cargo run -p ...` form) that is *the* entrypoint, with `wasmmachine serve` / `wasmmachine run <prompt>` / `wasmmachine stop` subcommands. The 22 binaries are implementation; the one entrypoint is capability. |

**Canonical example** (seeded from the Cosmonic experience,
2026-10-05): the moment an operator asks "why the fuck is this
asking for all my container registry credentials?" the leak is
not about registry credentials; the leak is about WasmMachine
requiring the operator to understand that the artifact is
container-shaped. Capability-level framing: *"WasmMachine would
like permission to publish an artifact to a registry you
control; which one?"*

## §Z — Campaign close-out

### Level reached

**Level 1 — Walked.** Every §1-§10 section carries a verdict on
both axes. The walk is on the author-contaminated path only; a
true newcomer run remains the actual campaign close.

- **Level 1 — Walked:** achieved (contaminated). The campaign
  exists as data; this document is the data.
- **Level 2 — Pleasant:** **not reached.** Two ARCHITECTURAL-
  LEAK intrinsic verdicts (§1, §3), several GAPs, a probable
  LEAK on §8 pending live confirmation.
- **Level 3 — Trustworthy:** **not reached.** The journey
  verdicts for §2-§10 are BLOCKED BY §1 — the end-to-end chain
  does not deliver a newcomer to the Inspector.

### Headline

The walk reveals a **shape mismatch, not a quality problem**.
WasmMachine's runtime substrate is remarkably complete — the
authority model, the Firecracker/broker/microVM stack, the
Mohabi + Claude Code bridge, the Inspector, FortuneCookie,
TegmentumIAM, ZeroFS all exist and are capability-shaped on the
architectural side. The *product shell* around that substrate —
the one-sentence pitch, the one-command install, the one
canonical start, the one way to give the agent work — barely
exists. The §1 ARCHITECTURAL-LEAK is the organising fact: the
discover surface describes the implementation substrate as the
product. Every downstream journey verdict reduces to that.

An uncharitable but accurate restatement:

> **We have built an excellent runtime with a largely
> nonexistent product shell.**

A charitable restatement that is also accurate:

> **The hard parts are shipped. What remains is a product
> surface, not more architecture.**

Both can be true at once.

### Verdict matrix

| § | Intrinsic | Journey |
|---|---|---|
| §0 | GAP | GAP |
| §1 | ARCHITECTURAL-LEAK | ARCHITECTURAL-LEAK |
| §2 | GAP | BLOCKED BY §1 |
| §3 | ARCHITECTURAL-LEAK | BLOCKED BY §1, §2 |
| §4 | GAP | BLOCKED BY §1, §3 |
| §5 | GAP | BLOCKED BY §4 |
| §6 | GAP (likely PASS-WITH-FRICTION when verified) | BLOCKED BY §4, §5 |
| §7 | PASS-WITH-FRICTION (provisional) | BLOCKED BY §1-§6 |
| §8 | PASS-WITH-FRICTION (provisional, LEAK candidate) | BLOCKED BY §1-§7 |
| §9 | GAP | BLOCKED BY §1-§3 |
| §10 | PASS-WITH-FRICTION | BLOCKED BY §1, §9 |

### Close-out fields

- **GAP backlog opened (issue / ticket refs):** none yet. Walk
  deliberately does not open backlog items; §Z's handoff is a
  future decision.
- **ARCHITECTURAL-LEAK findings sent back to design (how):** §N
  catalog entries for §1 and §3 are the deliverables. §8's
  pending LEAK candidate waits on a live walk.
- **Decision — Campaign II opens on:** awaiting user call. The
  campaign brief said Campaign II deliberately expands the
  workload envelope; prerequisite is at least a clean §1
  journey, which this walk did not deliver and did not try to.
- **One-paragraph verdict for the project log:** *WasmMachine
  Campaign I (Fresh User Walk) completed on an
  author-contaminated path on 2026-10-07. Two intrinsic
  ARCHITECTURAL-LEAK findings (§1 discover surface, §3 start
  entrypoint). §4-§9 produced predominantly GAP verdicts with
  the substrate graded better than the surface in every case.
  Journey verdicts are BLOCKED-BY-§1 end-to-end: no fresh user
  reaches §10. The campaign's organising finding is a shape
  mismatch — runtime substrate is complete; product shell is
  not — and the recommended next step is to run the §1 product
  variant (sketch the discover surface) before anything else.*

## Deliberate non-goals

- **Not a demo.** The campaign is a measurement, not a sell. A
  walk that produces a devastating catalog of GAPs is a success.
- **Not a bake-off.** Comparisons with Docker / Cosmonic / E2B /
  Firecracker only appear in §1 and only to answer "why would I
  use this instead?". The rest of the walk measures WasmMachine
  against its own stated principle.
- **No architecture work during the walk.** The point of
  Campaign I is to stop building and start measuring; any
  implementation that lands between §1 and §Z contaminates the
  measurement. Fixes go in the GAP backlog and are addressed
  after the walk closes, not during it.
- **No author help in the recorded path.** Author help still
  happens; it just lands in §11 instead of becoming invisible.

## Related documents

- `docs/research/cosmonic-compatibility-report.md` — mothballed
  prior campaign; template ancestor.
- `crates/wasmos-authority-model/` — Inspector data model that
  §10 measures.
- `crates/wasmmachine-inspect-cli/` — CLI the operator reaches
  for in §10.
- `crates/wasmmachine-inspect-web/` — Web surface the operator
  reaches for in §10, if they reach for one at all.

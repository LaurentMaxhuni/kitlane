# Claude features

Kitlane has two optional, user-initiated features powered by Claude
(`claude-opus-5-5`) through the Anthropic Messages API:

1. **AI cross-OS matching** for apps the deterministic catalog cannot identify.
2. **Assistant**, a natural-language page that reads your inventory through
   read-only local tools and can propose installs.

Neither feature runs unless you click a button or send a message. Neither one
installs, removes or updates software. The existing TypeSafe Jev alternatives
feature ([ai-suggestions.md](ai-suggestions.md)) is separate and unchanged.

## API key

- Settings → **Claude (Anthropic)** saves a key in the OS credential store
  under the account `kitlane.ai.anthropic.v1`. Kitlane never writes the key to
  JSON, redb or logs.
- If no key is saved, `ANTHROPIC_API_KEY` from the process environment is used.
  A saved key takes precedence over the environment key.
- **Forget saved key** removes only the saved key; an environment key stays
  available.
- **Check key** calls the token-free `GET /v1/models` endpoint.
- Keys must be 8–512 printable ASCII characters. In-memory key strings use
  `Zeroizing`, and the `x-api-key` header is marked sensitive.
- Credential-store failures are surfaced. Error messages never include keys,
  headers or response bodies.

## Transport

- Requests go to `POST https://api.anthropic.com/v1/messages` with
  `anthropic-version: 2026-10-21` and `anthropic-beta:
  server-side-fallback-2026-07-01`.
- The body sets `"fallbacks": "default"` and `max_tokens: 16000`.
  `output_config.effort` is `medium` for matching and `high` for the Assistant.
- Thinking is always on for this model, so the `thinking` field is omitted.
  Kitlane never sends `temperature`, `top_p`, `top_k`, `budget_tokens`, a forced
  `tool_choice` or an assistant prefill.
- Every tool is `strict: true`, with `additionalProperties: false` and a
  `required` list. Numeric and length bounds are enforced in code.
- The client uses HTTPS only, follows no redirects, and has a 10 s connect
  timeout and a 120 s request timeout. Response bodies are capped at 1 MiB.
- Retries:
  - 429 and 529 get one retry, honoring `retry-after` capped at 20 s.
  - Other 4xx responses are never retried.
  - Network failures require a new explicit action.
- `stop_reason` is checked before reading content:
  - **`refusal`:** if it is still the result after server-side fallbacks,
    Kitlane abstains with a user-facing message.
  - **`max_tokens`:** reported as a cut-off answer.
- Assistant `content` arrays, including thinking blocks, are echoed back
  unchanged. Unknown blocks such as `fallback` are ignored when reading. Tool
  inputs are parsed as JSON values.

## AI cross-OS matching

### Where it appears

- In Library details for a local app with no catalog match.
- On Devices for an `Unknown` compatibility entry that maps to exactly one
  unmatched app on its source device. Several same-named unmatched apps on one
  device disable the control.

### What is sent

Clicking **Find a match with AI** sends:

- the selected app's name, publisher, version and source OS, plus the target OS;
- up to 20 candidates (id, name, publisher and package manager/id), retrieved
  locally from the bundled catalog by token overlap on names and publishers.

Candidates come from curated products, the Homebrew/Flathub provider index and
the WinGet index. Retrieval code is in `core/src/catalog/search.rs`; it only
shortlists and never matches by itself. If no catalog product shares a word with
the app name, Kitlane abstains locally and sends nothing.

App ids, device ids, paths, registry keys, native/bundle ids, origins and icons
are never sent.

### Validation and thresholds

Claude must answer by calling `choose_match` with `candidate_id` (an offered id
or `"none"`), `confidence` (0–1) and `rationale` (300 characters or fewer). Code
accepts exactly one such call. Any of the following makes Kitlane abstain:

- no tool call, or several calls;
- an id that was not offered;
- `"none"`;
- a non-numeric or out-of-range confidence;
- confidence below **0.75**;
- an over-length rationale;
- extra fields.

The package shown with a result comes from `Product::install_target(target)`,
never from the model.

### Labels and decisions

- Results are labelled **AI-suggested match**, with the confidence and the model
  that answered (a server-side fallback may answer from a different model).
- They are never "reviewed", never mark anything `Unavailable` and never
  override a deterministic catalog match.
- Nothing affects plans until you click **Confirm match**. **Reject** records
  the opposite decision.
- Decisions are stored only on this computer, never synced, in
  `ai-matches.json` in the Kitlane state directory (`%LOCALAPPDATA%\Kitlane`,
  `~/Library/Application Support/Kitlane` or `$XDG_STATE_HOME/Kitlane`).
- The schema is versioned (`schema_version: 1`). Writes are atomic and the file
  is bounded to 512 KiB / 2,000 decisions. Unknown fields are ignored. Corrupt
  files are preserved rather than overwritten.
- A decision applies only while the app's inventory name is unchanged.
  **Forget this decision** removes it.

### Planner integration

`build_plan` stays deterministic. `ai_match::apply_confirmed_matches` then
changes only `Unknown` entries that have a confirmed decision:

| Condition | Resulting entry |
| --- | --- |
| The confirmed product resolves one package for the target OS | `ReviewRequired` with `install` from the resolver |
| The product already appears on the target | `AlreadyPresent`, with no install |
| The product already has a deterministic entry | Stays `Unknown`, noted as listed separately, so there are no duplicate proposals |
| Otherwise | Stays `Unknown` |

Each changed reason starts with "AI-suggested, user-confirmed". The function
returns the indices of AI-derived entries; the UI keeps them in
`KitlaneApp::ai_plan_entries` and labels them "AI-suggested match".

## Assistant

### Consent

Before the first message of a session, a consent card lists every device whose
data Claude can request, with app counts, and offers a preview of the exact
JSON. Sending requires the **Allow sending this to Anthropic for this session**
toggle. Consent, conversation history and pending results reset on sign-out,
like sync consent.

| Can be sent | Never sent |
| --- | --- |
| App names, publishers, versions | Paths, registry keys |
| Catalog product ids and compatibility status | Native, bundle or package-origin ids |
| Device display names and OS, as handles `this-device` and `peer-1`… | App ids, device UUIDs |
| Your messages | Icons, account ids or email |

Only this device and peers whose snapshots are already shared are included.

### Tools

All tools run locally and are read-only:

- `list_devices`
- `list_apps(device)`, with at most 400 apps per call
- `search_catalog(query, platform)`
- `get_plan(target_device)`, which runs `build_plan` and then applies confirmed
  AI matches
- `propose_install(product_id, target_device)`

`propose_install` only validates. It requires that:

- the product exists in the catalog;
- it is not already present on the target;
- `install_target` resolves exactly one package for that device's OS.

It then returns a proposal card. The model never receives package ids for
proposals and cannot create them.

### Turns and history

- Each user message allows at most **8** API round trips.
- If the cap is hit, or any error, refusal or truncation occurs, the turn is
  rolled back so the history never holds an unanswered `tool_use`.
- Results for several tool calls go back in one user message.
- History lives in memory only. **Clear** discards it.
- Token usage for the session is shown, including cache reads.
- The system prompt is stable and marked `cache_control: ephemeral`. Volatile
  data reaches the model only through tool results.

### Install hook for the Devices page

A proposal card's **Open in Devices** action calls
`KitlaneApp::open_proposal(ProposalFocus { peer_device_id, product_id })`
(`kitlane_core::assistant::ProposalFocus`). The call:

- switches to Devices and sets `KitlaneApp::proposal_focus`;
- expands that source device's "Shared apps & compatibility" list once;
- highlights the `PlanEntry` with that `product_id` and scrolls to it.

The Install button belongs to that entry and reads `PlanEntry.install`. Kitlane
installs only on the computer it runs on, so the action is offered only when the
target is `this-device` and this device's plan has a matching `ReviewRequired`
entry with `install` set. Cards for peer targets explain that the user must open
Kitlane on that device.

## Limits and verification

- Retrieval is word overlap, so a real counterpart with a different name may not
  be shortlisted. In that case Claude should abstain.
- Confidence is the model's own estimate, not a calibrated probability.
- The live API path has not been exercised in CI.

Offline tests use fixture responses and make no network calls. They cover:

- request shape;
- response parsing (text, `tool_use`, several `tool_use` blocks, refusal,
  malformed JSON, oversize bodies);
- `choose_match` thresholds;
- the 8-iteration cap and history rollback;
- consent gating;
- sentinel checks that no app id, native id, origin or device UUID reaches a
  request body;
- `propose_install` validation;
- store round-trips;
- the planner upgrade.

Run them with:

```powershell
cargo test --workspace --locked
```

The opt-in live smoke test uses synthetic data only, checks the key, runs one
match and one Assistant turn, and incurs provider usage:

```powershell
$env:ANTHROPIC_API_KEY = '...'
cargo test --locked --bin kitlane claude_client::tests::live_smoke_match_and_assistant_turn -- --ignored --nocapture
```

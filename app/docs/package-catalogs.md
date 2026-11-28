# Package-manager catalog matching

Snapshot generated 2026-11-28. Matching runs locally against bundled metadata;
scanning does not send an installed-app list to a service or execute package scripts.

| Source | Coverage in snapshot | Recognition |
| --- | --- | --- |
| WinGet | 16,545 packages; 112,801 unambiguous uninstall codes; 17,713 name/publisher pairs; 317 unambiguous MSIX package family names | Exact registry code first, then conservative name/publisher metadata; MSIX/Store apps by exact package family name only |
| Homebrew Cask | 6,939 active casks; 1,141 unambiguous bundle identifiers | Exact bundle IDs explicitly declared by cask `uninstall`/`quit` metadata |
| Flathub | 3,387 desktop applications | Full installed stable ref and exact app ID corroborated by the catalog ref |

Homebrew casks without an explicit, unambiguous bundle ID remain available as
cross-platform package references but cannot recognize a local bundle by name alone.
Disabled/deprecated casks, Flatpak runtimes, beta refs and conflicting IDs are excluded.
AppStream's unlocalized name is used; legacy `.desktop` component IDs are resolved
through their explicit bundle refs, never by guessing a package ID.

WinGet name matching removes ASCII spacing/punctuation, preserving `+`, `#`, `@`,
digits and channel words. It never strips version numbers or architecture labels.
Publisher matching removes only common trailing legal suffixes. Both normalized
fields must identify exactly one package; the name must also equal the current
canonical package display name, and the publisher must match the
package-ID publisher namespace. Non-ASCII or conflicting metadata abstains. An exact
uninstall code can still associate an app whose publisher field is missing.

MSIX/Store observations match only through the source index's `pfns2` table:
the observed package family name, compared case-insensitively, must belong to
exactly one WinGet package. Families shared by several packages (for example
Firefox stable and ESR) are dropped at import. Store display names and publishers
are never compared, and most Microsoft Store-only apps have no WinGet family
entry, so they stay unmatched. WinGet index schema 3 adds these families; the
importer accepts only the inspected source schemas 2.0 and 2.1.

`provider-links.json` records explicit package relationships to curated products
and WinGet IDs. Additional Homebrew/Flathub relationships require an exact HTTPS
homepage plus a matching default name, unique and reciprocal in both catalogs. Name-only
matches never establish cross-OS identity. Versioned and prerelease Homebrew casks
are excluded from automatic cross-OS links.

The WinGet source index has no homepage, publisher URL or other identity field
beyond IDs, names, monikers, tags and commands, so WinGet links are never derived
automatically at import. The 2026-11-28 refresh added 750 explicit links for 644
WinGet packages to `provider-links.json`. Each was checked against the package's
fetched default-locale winget-pkgs manifest: its `PackageUrl`, normalized like
provider homepages, must exactly equal the HTTPS homepage of every linked
Homebrew cask and Flathub app from the same refresh. 721 provider keys also have
an exact, unique default name on both sides. 29 keys were reviewed individually,
mostly where names differ (for example "Mozilla Thunderbird (en-US)" and
"Thunderbird"), with channels, portable builds and same-named products excluded. The automatic
name-and-homepage candidates were not reviewed by hand one by one. Every link
records its manifest URL, matched homepage and the rule that accepted each key in
[`provider-link-evidence.json`](../core/catalog/provider-link-evidence.json).
A homepage match is metadata agreement, not proof of vendor identity.

Cross-OS groups (canonical identities whose packages or WinGet ID cover several
OS families): 684 span two OSes and 128 span all three, up from 241 and 22 in
the previous snapshot. 269 groups contain both a Homebrew and a Flathub package. Release channels and separate forks retain separate IDs;
for example, the community Linux GitHub Desktop fork is not the official product.

Legacy Flatpak snapshots containing only an app ID abstain until rescanned, since
they cannot distinguish stable from beta. New scans preserve the complete ref in
the existing optional native identifier field, retaining wire compatibility.

App details expose package IDs and source-page links. Availability means either
reviewed vendor evidence or a package listing for that OS family. Source evidence
and notes explain which applies. Curated vendor restrictions take precedence;
absence from a manager means unknown, not unavailable. A community package may use
wrappers or differ from the vendor distribution. Architecture, OS release,
distribution, licensing, binary signatures and actual execution are not verified.
The compatibility planner therefore proposes review rather than installation.
An already-recognized counterpart is not proposed for reinstall.

Flatpak remote aliases are observations, not repository authentication. A catalog
association from an exact app ID does not authenticate the installed package or its
remote. The current scanner coverage is the Windows uninstall registry,
current-user Windows MSIX/Store packages, macOS app bundles, and user/system
Flatpak apps; portable apps, native Linux package inventories and other scan
exclusions remain outside these adapters. No package
manager can recognize every program, and unresolved apps stay visible.

## Refresh

Downloads are untrusted data. Put them in a new, empty directory under `target/`
and run the stdlib-only importers in isolated mode (`python -I`) from `app/`:

```powershell
$refresh = 'target/catalog-refresh-YYYY-MM-DD'
New-Item -ItemType Directory $refresh
curl.exe -fL https://cdn.winget.microsoft.com/cache/source2.msix -o "$refresh/winget.msix"
python -I tools/import-winget-catalog.py --source "$refresh/winget.msix" --output core/catalog/winget-index.json --generated-on YYYY-MM-DD
```

Download the documented [Homebrew JSON API](https://formulae.brew.sh/docs/api/) and
[Flathub AppStream catalog](https://docs.flathub.org/docs/for-app-authors/metainfo-guidelines):

```powershell
curl.exe -fL https://formulae.brew.sh/api/cask.json -o "$refresh/cask.json"
curl.exe -fL https://dl.flathub.org/repo/appstream/x86_64/appstream.xml.gz -o "$refresh/appstream.xml.gz"
python -I tools/import-provider-catalog.py --homebrew "$refresh/cask.json" --flathub "$refresh/appstream.xml.gz" --links core/catalog/provider-links.json --output core/catalog/provider-index.json --generated-on YYYY-MM-DD
python -I -m unittest discover -s tools/tests
cargo test --workspace --locked
```

Importers use Python stdlib only. They bound inputs, reject malformed metadata,
record source SHA-256 digests/dates and replace output atomically after validation.
Runtime validation checks schemas, sources, counts, identifiers, dates, URLs,
duplicate mappings and canonical references. Digests document refresh inputs; they
do not certify publisher identity. The provider evidence date is the catalog
snapshot date, not a claim that every vendor page was manually reviewed.

Catalogs refresh with application builds/releases, not automatically at runtime.
Homebrew package definitions are BSD-2-Clause; WinGet retains its bundled MIT
notice. See [provider attribution](../core/catalog/provider-NOTICE.md).

If a refresh removes a linked cask or Flathub app, the provider importer fails;
remove the stale key rather than relaxing the check. The 2026-11-28 refresh kept
all 49 earlier links.

## Validation (2026-11-28)

- WinGet source schema 2.1 (`lastwritetime` 2026-11-28), SHA-256
  `45660c46260eef2024ea5c0b633d9116fb12f70ea57c244b192d1bd609b6c643`.
  Homebrew `cask.json` SHA-256 `8b9638fdf3bed729ca38c17843dda0a5efe4e070bd904c75faa7acda72f3236e`;
  Flathub AppStream SHA-256 `d094e2de62cae9433260211fc06725ef8846263a78a00a2f0c5fbcc32f86bc24`.
- 245 Rust workspace tests passed (six opt-in tests ignored; the new MSIX
  worker-thread query was run explicitly and read 41 packages). 20 Python
  importer tests, 13 account-api tests (one database test skipped without
  `DATABASE_URL`), TypeScript typecheck, formatting and strict workspace Clippy
  passed. `kitlane-core` strict Clippy also passed for Linux x86_64 and macOS
  Apple Silicon targets.
- Bundled index limits were not approached: 10,326 of 30,000 provider packages
  (2.3 MB of 16 MiB) and a 7.5 MB WinGet index (32 MiB limit).
- Read-only Windows diagnostic on the development machine: 204 applications
  (163 registry, 41 MSIX/Store) and 91 catalog matches. Registry: 84 matches (64
  through WinGet identifiers, 9 through name/publisher metadata). MSIX/Store: 7 of
  41 through package family names. Three coverage warnings. Before the refresh
  the same registry scan had 79 matches (58 identifiers, 10 metadata) and no
  MSIX coverage.

## Validation (2026-10-16)

- 222 Rust workspace tests passed; five existing opt-in tests remain ignored.
- 17 Python importer tests passed; both indexes regenerated byte-for-byte.
- Formatting and strict workspace Clippy passed. The sandbox emitted incremental
  cache hard-link warnings and used file copies; no code lint failures remained.
- Core compile checks passed for Linux x86_64 and macOS Apple Silicon.
- Read-only Windows diagnostic: 144 entries, 72 catalog matches (51 through WinGet
  identifiers, 10 through name/publisher metadata), three coverage warnings.
- Native app-details preview checked with synthetic inventory and package links.
  Interactive macOS/Linux scans still require testing on those operating systems.

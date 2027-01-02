# AGENTS.md — Coding Agent Guide for travel_mapper

Rust 2024 edition / Axum web server / SQLite via sqlx / Leptos SSR components.
Task runner: [mise](https://mise.jdx.dev/). Pre-commit hooks via [prek](https://github.com/j178/prek).

## Build / Run / Test Commands

All commands assume `mise install` has been run first.

```bash
# Build
mise run build            # debug build (alias: b)
mise run build:release    # release build (LTO + strip)

# Run
mise run serve            # cargo watch auto-reload server on :3000
mise run worker           # background sync worker
mise run dev              # seed + serve + worker together

# Database
mise run db:migrate       # create DB + run migrations
mise run db:reset         # drop, recreate, migrate
mise run db:prepare       # regenerate .sqlx/ query cache (REQUIRED after changing queries)
mise run seed             # create test user (test:test)

# Test
mise run test             # cargo nextest (alias: t)
mise run test -- -E 'test(name)' # run single test by name filter
mise run test -- -E 'test(/regex/)' # run tests matching regex

# Lint
mise run lint             # clippy --all-targets --all-features -- -D warnings
mise run lint:fix         # clippy --fix
mise run format           # cargo fmt (alias: f)
mise run format:check     # cargo fmt --check
mise run check            # lint + format:check together
```

## Project Structure

```
src/
  lib.rs                            # top-level modules, #![warn(clippy::pedantic)]
  bin/
    server.rs                       # HTTP server entry point
    sync_worker.rs                  # background sync worker entry point
    seed.rs                         # DB seeding for development
  auth.rs                           # encryption, session helpers
  db.rs + db/                       # sqlx query objects (one file per table/command)
    api_keys.rs                     # programmatic access tokens
    attachments.rs                  # photo/file attachments on journeys
    credentials.rs                  # encrypted TripIt OAuth tokens
    email_verifications.rs          # pending email verification tokens
    feed_tokens.rs                  # per-user calendar feed access tokens
    hops.rs + hops/                 # one file per query command
      create.rs, create_from_csv.rs, create_manual.rs
      delete_for_trip.rs, delete_stale.rs
      exists_in_trip.rs, get_all.rs, get_all_for_stats.rs
      get_by_id.rs, get_for_trip.rs, get_unassigned.rs
      replace_for_trip.rs, search.rs, update_by_id.rs
    oauth_tokens.rs                 # temporary OAuth flow tokens
    push_subscriptions.rs           # Web Push notification subscriptions
    sessions.rs                     # cookie-based browser sessions
    share_tokens.rs                 # per-user shareable stats access tokens
    status_enrichments.rs           # live/historical flight status data
    sync_jobs.rs                    # background sync job queue
    sync_state.rs                   # per-user sync progress and status
    trips.rs                        # named travel trip groups
    users.rs                        # registration and lookup
  distance.rs                       # haversine great-circle distance calculation
  geocode.rs + geocode/             # Nominatim geocoding + IATA airport lookup
    airports.rs                     # IATA code → coordinates
    nominatim.rs                    # OpenStreetMap geocoding client
    resolve.rs                      # coordinate resolution orchestration
    sanitize.rs                     # address string cleanup
  integrations.rs + integrations/   # third-party travel data sources
    airlabs.rs                      # AirLabs flight status API client
    flight_status.rs                # FlightStatusApi trait + shared types
    generic_csv.rs                  # auto-detects Flighty, myFlightradar24, OpenFlights, App in the Air
    opensky.rs                      # OpenSky Network route verification via ADS-B data
    transitland.rs + transitland/   # Transitland GTFS-RT rail status enrichment
      cache.rs                      # feed response caching
      client.rs                     # HTTP client
      feed_discovery.rs             # GTFS feed URL discovery
      gtfs_rt.rs                    # GTFS-RT protobuf parsing
      matcher.rs                    # trip update matching
    tripit.rs + tripit/             # TripIt integration
      auth.rs                       # OAuth 1.0a signing
      fetch.rs + fetch/             # TripIt API data fetching
        client.rs                   # HTTP client + response handling
        parsers.rs                  # JSON → domain type parsing
        trips.rs                    # trip list + detail fetching
  server.rs + server/               # Axum web server
    components.rs + components/     # shared Leptos UI components
      auth_page.rs, carrier_icon.rs, error_page.rs, navbar.rs, shell.rs
    email.rs                        # email delivery for verification and notifications
    error.rs                        # error response types
    extractors.rs + extractors/     # Axum extractors
      auth_user.rs                  # AuthUser (FromRequestParts)
      form_or_json.rs               # FormOrJson content-type-aware body extractor
    middleware.rs                   # Tower tracing middleware (request spans, response logging)
    pages.rs + pages/               # Leptos SSR page components
      add_journey.rs, landing.rs, login.rs, register.rs
      not_found.rs, unauthorized.rs, stats.rs
      trips.rs, trip_detail.rs      # trip list and detail pages
      dashboard.rs + dashboard/
        travel_stats.rs             # travel statistics sub-component
      journey_detail.rs + journey_detail/  # per-travel-type detail sections
        boat_section.rs, edit_form.rs, flight_section.rs
        rail_section.rs, transport_section.rs
      settings.rs + settings/       # settings page sections
        api_keys_section.rs, csv_import_section.rs
        email_section.rs            # email address and verification status
        feed_section.rs             # calendar feed subscription
        profile_section.rs          # user profile (name, email)
        push_section.rs             # Web Push notification subscription
        share_section.rs            # shareable stats link
        sync_section.rs, tripit_section.rs
    push.rs                         # Web Push notification delivery
    routes.rs + routes/             # one file per route handler
      api_keys.rs, attachments.rs, csv_import.rs
      email.rs, feed.rs, feed_tokens.rs
      health.rs, journeys.rs, login.rs, logout.rs
      profile.rs, push.rs, register.rs
      settings.rs, share.rs, share_tokens.rs
      static_assets.rs, stats.rs, sync.rs
      trips.rs                      # trip CRUD + journey assignment
      tripit_callback.rs, tripit_connect.rs, tripit_credentials.rs
      verify_email.rs               # email verification link handler
    session.rs                      # session management
    state.rs                        # AppState definition
  worker.rs                         # background sync orchestration
  telemetry.rs                      # tracing/logging setup
migrations/                         # SQLite migrations (sqlx migrate)
static/                             # JS, icons, PWA assets served at runtime
  sw.js                             # service worker: precache, offline shell, push notifications
  logo.svg                          # app logo / PWA icon
  icons/                            # travel-type SVG icons
    boat.svg, plane.svg, train.svg, transport.svg
  js/                               # page scripts and type declarations, embedded at compile time
    add-journey.js                  # add-journey form: travel-type toggle, IATA autocomplete
    journey-map.js                  # single-journey Leaflet map on detail page
    map.js                          # dashboard Leaflet map with arc layers, filters, popups
    nav.js                          # mobile navigation hamburger toggle
    stats-map.js                    # stats page choropleth map and year filter
    globals.d.ts                    # ambient types for third-party browser globals (Leaflet, etc.)
    types.d.ts                      # shared TS declarations for JS files (HopResponse, etc.)
  css/                              # CSS split into logical partials, concatenated at compile time
    tokens.css                      # design tokens / CSS custom properties
    reset.css                       # box-sizing reset and body defaults
    layout.css                      # container classes
    typography.css                  # headings, paragraphs, links, code
    nav.css                         # navigation bar + mobile responsive
    cards.css                       # generic .card component
    buttons.css                     # button variants (primary, success, danger, secondary)
    forms.css                       # form inputs, file inputs, alerts
    dashboard.css                   # dashboard layout, stat cards, journey list, sidebar
    map.css                         # map container, legend, controls, filters, popups
    pages.css                       # landing/hero, error, auth, data pages
    stats.css                       # stats page layout, year filter, grid, choropleth
    journey-detail.css              # journey detail page, edit slide-in panel
    utilities.css                   # utility margins and global responsive overrides
```

## Module Conventions

- **No `mod.rs` files.** Use `foo.rs` + `foo/` directory pattern (Rust 2018+ style).
- **No `helpers.rs` or `types.rs` files.** These are anti-patterns — place types alongside the code that uses them and co-locate helper functions with their callers.
- Parent module file declares `pub mod child;` for each submodule.
- Doc comments on every `pub mod` declaration:
  ```rust
  /// Query objects for the `hops` table — individual travel legs.
  pub mod hops;
  ```

## Import Ordering

All imports in a single group — no blank-line separation between local and external.

```rust
use super::{ErrorResponse, MultiFormatResponse, openapi::Operation};
use crate::{db, server::{AppState, extractors::AuthUser}};
use axum::{extract::State, http::StatusCode, response::IntoResponse};
```

## Error Handling

**No `anyhow`.** Error strategy varies by layer:

| Layer          | Pattern                                                                                                                      |
| -------------- | ---------------------------------------------------------------------------------------------------------------------------- |
| DB             | Return `Result<T, sqlx::Error>`. Propagate with `?`.                                                                         |
| Domain         | `#[derive(Debug, thiserror::Error)]` enums/structs. Wrap into `sqlx::Error::Decode(Box::new(...))` when needed.              |
| Web helpers    | Return `Result<T, (StatusCode, String)>` for direct HTTP mapping.                                                            |
| Route handlers | Use concrete `output::Output` types for API routes, including `Result<T, E>` and `(CookieJar, T)`. |

## DB / sqlx Patterns

- **Query objects**: small structs like `Create<'a>`, `GetAll`, `DeleteForTrip` with `pub async fn execute(&self, pool: &SqlitePool) -> Result<T, sqlx::Error>`.
- **Compile-time checked SQL**: `sqlx::query!()` and `sqlx::query_as!()` macros only.
- **Dynamic IN clauses**: use SQLite's `json_each()` table-valued function instead of `QueryBuilder`. Serialize IDs to a JSON array string and bind it as a single parameter:
  ```rust
  let ids_json = serde_json::to_string(&ids)
      .map_err(|e| sqlx::Error::Decode(Box::new(e)))?;
  sqlx::query!(
      "DELETE FROM hops WHERE user_id = ? AND trip_id NOT IN (SELECT value FROM json_each(?))",
      user_id,
      ids_json,
  )
  ```
- **PRAGMA exception**: SQLite PRAGMAs return untyped columns that `sqlx::query!()` cannot handle. These are the only queries allowed to use runtime `sqlx::query()`.
- **Row mapping**: internal `HopRow` struct matching query output, then `impl TryFrom<HopRow> for Row`.
- **Transactions**: `let mut tx = pool.begin().await?;` → queries on `&mut *tx` → `tx.commit().await?;`
- **Migrations**: sequential SQL files in `migrations/`. Never modify committed migrations.

## Axum Route Handler Patterns

- Extractors: `State<AppState>`, `AuthUser` (custom `FromRequestParts`), `FormOrJson` (content-type-aware body), `CookieJar`, `HeaderMap`, `Bytes`.
- Content negotiation: `negotiate_format(&headers)` → `MultiFormatResponse` trait for JSON/CSV/HTML.
- Form + JSON: `FormOrJson<T>` parses the body based on Content-Type. Use `Result<FormOrJson<T>, FormOrJsonRejection>` for custom redirects on parse failure.
- OpenAPI: put `///` comments above `#[api_route("/path", get)]` from `travel_mapper_macros`. The first paragraph supplies the summary and later paragraphs supply the Markdown description. The first URL segment supplies the tag. Extractors supply authentication, parameters and request schemas. The return type supplies response schemas and statuses. Use `tag = "attachments"` in the attribute to override the tag. List aliases in the same attribute, such as `#[api_route("/trips/{id}", put, post)]`. See [the route guide](docs/rust-axum.md#12-openapi).

## Type & Naming Conventions

- DB structs: short verb nouns — `Create`, `GetAll`, `GetByUserId`
- Error types: suffix with `Error` — `ParseTravelTypeError`, `AuthError`
- Enums: derive `Debug`, `Clone`, `PartialEq`, `Serialize`, `JsonSchema` as needed
- Use `#[must_use]` on pure helper functions

## Testing

- **Inline tests**: `#[cfg(test)] mod tests { ... }` in the same file — no separate test files.
- **Async**: all tests use `#[tokio::test]`.
- **DB helpers** (in `src/db.rs` `#[cfg(test)]` module): `test_pool()` (in-memory SQLite), `test_user(&pool, name)`.
- **Server helpers** (in `src/server.rs` `#[cfg(test)] pub(crate) mod test_helpers`): `test_app_state`, `auth_cookie_for_user`, `api_key_for_user`, `body_text`, `sample_hop`, `MockTripItApiWithData`.
- Tests run against in-memory SQLite (`sqlite:file:{UUID}?mode=memory&cache=shared`) — no external DB needed.

## Clippy & Formatting

- `#![warn(clippy::pedantic)]` is set in `lib.rs`. All pedantic lints are active.
- **Never use `#[allow(...)]`** to suppress clippy warnings. Fix the underlying code.
  - Exception: Leptos component modules (`pages.rs`, `components.rs`) allow `clippy::must_use_candidate` and `clippy::needless_pass_by_value` because the `#[component]` macro generates code that triggers these.
- No `rustfmt.toml` — default `cargo fmt` settings apply.
- Lint command treats warnings as errors: `-- -D warnings`.

## Logging

`tracing` with structured fields: `tracing::info!(user_id = auth.user_id, job_id, "sync job enqueued");`

## No Inline CSS or JS in Rust Files

**Never embed CSS or JavaScript directly in `.rs` files.** All styling and client-side behavior must live in external files under `static/css/` and `static/js/`.

### What is forbidden

- **Inline `style=` attributes** in Leptos `view!` markup (e.g., `style="display:none"`, `style="margin:0"`).
- **Inline event handlers** (`onclick=`, `onchange=`, `onsubmit=`, etc.) containing JS code.
- **`<script>` tags with literal JS** inside Rust string literals or raw strings.
- **`format!` macros producing JS or CSS** (e.g., building `onclick` handlers or `style` values with `format!`).
- **Rust `const` / `static` strings containing JS code** (e.g., `const PUSH_SCRIPT: &str = r"..."`).

### What to do instead

| Need | Approach |
| --- | --- |
| Hide/show elements | Add a CSS class (e.g., `.hidden { display: none; }`) and toggle it with JS via `classList`. |
| Dynamic widths/sizes | Use a CSS custom property on the element (`style="--pct: 42%"`) and reference it in CSS (`.bar { width: var(--pct); }`). Prefer `data-*` attributes + external JS when possible. |
| Event handlers | Use `data-*` attributes or element IDs in markup; attach listeners in an external `.js` file under `static/js/`. |
| Page-specific scripts | Create a new file in `static/js/`, add an `include_str!` + `js_handler!` in `static_assets.rs`, and reference it with `<script src="..." defer>` in the page component. |
| Page-specific styles | Add rules to the appropriate CSS partial in `static/css/` (or create a new partial and add its `include_str!` to the `serve_css` handler). |

### Acceptable exceptions

- **`<script type="application/json">`** blocks injecting server-side data as JSON payloads for external scripts to consume — these contain data, not executable code.
- **`include_str!` of external `.js` / `.css` files** in `static_assets.rs` — this is the compile-time bundling mechanism and is expected.

## Key Constraints

1. **Never modify committed migrations** — only safe to edit uncommitted ones.
2. **No `mod.rs` files** — use `foo.rs` + `foo/` pattern.
3. **No `#[allow(...)]`** — fix all clippy warnings at source (Leptos component modules exempted, see above).
4. **Coordinates are non-nullable** — `f64` everywhere, resolve via airport lookup or geocoding.
5. **Regenerate `.sqlx/`** after any SQL query change: `mise run db:prepare`.
6. **Feature flag `ssr`** gates Leptos server-side rendering — don't break SSR compilation.
7. **No `unsafe`** — the codebase has zero unsafe blocks; keep it that way.
8. **No `anyhow`** — use `thiserror` for domain errors, `sqlx::Error` for DB layer.
9. **No inline CSS or JS in Rust files** — see [No Inline CSS or JS in Rust Files](#no-inline-css-or-js-in-rust-files) above.

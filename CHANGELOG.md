# Changelog

## [0.1.4](https://github.com/butlerx/travel-mapper/compare/v0.1.3...v0.1.4) (2027-01-02)


### Bug Fixes

* **maps:** serve the basemap and map libraries from the app ([f4ef0a0](https://github.com/butlerx/travel-mapper/commit/f4ef0a004c7773607b737d33e3f493fc9fef9d8d))
* stop syncs and imports from losing journey data ([8c88a7f](https://github.com/butlerx/travel-mapper/commit/8c88a7fe6f1a9a32b2ece8ce1bee42e78d1934e5))


### Code Improvements

* **api:** replace aide with typed Axum routes and OpenAPI generation ([8424666](https://github.com/butlerx/travel-mapper/commit/8424666e2aefeeae65baa793a49523c0609a2460))
* **errors:** use transparent wrappers and specific request errors ([e6dcb8e](https://github.com/butlerx/travel-mapper/commit/e6dcb8ec7c731b6deda862e90f311bf3bbcdedc4))

## [0.1.3](https://github.com/butlerx/travel-mapper/compare/v0.1.2...v0.1.3) (2026-11-27)


### Features

* **observability:** add OpenTelemetry server telemetry ([fdc6a36](https://github.com/butlerx/travel-mapper/commit/fdc6a360c5974d5144a93e67b2b87c1e7338309d))


### Bug Fixes

* **ci:** correct zigbuild action version comment ([#61](https://github.com/butlerx/travel-mapper/issues/61)) ([45420e4](https://github.com/butlerx/travel-mapper/commit/45420e45c6584f7ab155cbc175032668219a49b6))

## [0.1.2](https://github.com/butlerx/travel-mapper/compare/v0.1.1...v0.1.2) (2026-11-16)


### Bug Fixes

* **release:** build with cargo-zigbuild instead of cross ([#41](https://github.com/butlerx/travel-mapper/issues/41)) ([edb2c38](https://github.com/butlerx/travel-mapper/commit/edb2c38a8741ed52eaae939c1104ea66e282c9fc))

## [0.1.1](https://github.com/butlerx/travel-mapper/compare/v0.1.0...v0.1.1) (2026-11-16)


### Features

* implement Flighty parity roadmap — phases 1-2 + design overhaul ([cb18a0c](https://github.com/butlerx/travel-mapper/commit/cb18a0c1440ce38ddc7bf65c3ce235fc1d01e70f))
* make trips and journeys lay out the same ([9420a12](https://github.com/butlerx/travel-mapper/commit/9420a1284ae44ee33e2b30b702500fe721463e14))
* migrate maps to MapLibre GL JS + Protomaps vector tiles ([55e1e68](https://github.com/butlerx/travel-mapper/commit/55e1e6805b38870b8cd9677636bbae28d980ba7d))


### Bug Fixes

* broken tests ([d1ef676](https://github.com/butlerx/travel-mapper/commit/d1ef67688df11806b2f6399b3326fecf420bd13f))
* bump recursion limit ([3196bdc](https://github.com/butlerx/travel-mapper/commit/3196bdcf9c2616c9edf0557805083061bb5395a4))
* **deps:** drop unused leptos crates and declare axum multipart ([#30](https://github.com/butlerx/travel-mapper/issues/30)) ([611a8d4](https://github.com/butlerx/travel-mapper/commit/611a8d4c0a9deecc476765e6a5117fe0bee8037b))
* js types ([6b047f7](https://github.com/butlerx/travel-mapper/commit/6b047f7786d086e3b69eb27abc9c82b9553f4c49))
* qualify TripIt station coordinate repairs ([c500a01](https://github.com/butlerx/travel-mapper/commit/c500a019afe15174407c8a5c2027abdb53a59136))
* run db prepare in ci/cd ([20f9182](https://github.com/butlerx/travel-mapper/commit/20f9182846d69b6db1459efe1b04e035bd26104d))
* send complete flight identifiers to providers ([993bac7](https://github.com/butlerx/travel-mapper/commit/993bac7630a3dc8fa23f669e9d8bb47bc736bf41))


### Documentation

* Add better documentation to the openapi ([b1f4c12](https://github.com/butlerx/travel-mapper/commit/b1f4c124a80e781225288359b8f0f3e61a266080))
* capture the Flighty parity roadmap ([49577ef](https://github.com/butlerx/travel-mapper/commit/49577ef6ab07e5644fece011c65d182fc2bd1aed))

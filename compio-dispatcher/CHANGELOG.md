# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.12.0-beta.3](https://github.com/compio-rs/compio/compare/compio-dispatcher-v0.12.0-beta.2...compio-dispatcher-v0.12.0-beta.3) - 2026-12-26

### Changed

- [**breaking**] blocking pool ([#1201](https://github.com/compio-rs/compio/pull/1201))

## 0.12.0-beta.2 - 2026-11-29

### Added

- *(dispatcher)* take AsyncFnOnce in dispatch ([#1115](https://github.com/compio-rs/compio/pull/1115))

### Other

- *(dispatcher)* fix compile errors in README example ([#1143](https://github.com/compio-rs/compio/pull/1143))

## 0.12.0-beta.1 - 2026-09-27

### Added

- *(dispatcher)* attribute and name its tasks ([#1002](https://github.com/compio-rs/compio/pull/1002))

### Changed

- cleanup dependencies ([#1066](https://github.com/compio-rs/compio/pull/1066))

### Other

- *(fmt)* apply new nightly rustfmt ([#1023](https://github.com/compio-rs/compio/pull/1023))

## 0.11.0 - 2026-05-27

### Other

- updated the following local packages: compio-driver, compio-io, compio-runtime, compio-macros, compio-net, compio-signal

## 0.11.0-rc.2 - 2026-05-15

### Other

- updated the following local packages: compio-driver, compio-io, compio-runtime, compio-macros, compio-net, compio-signal

## 0.11.0-rc.1 - 2026-04-20

### Added

- *(signal,dispatcher)* [**breaking**] remove signalfd ([#794](https://github.com/compio-rs/compio/pull/794))
- *(dispatcher)* block standard POSIX signals on worker threads ([#672](https://github.com/compio-rs/compio/pull/672))

### Fixed

- unused_features ([#739](https://github.com/compio-rs/compio/pull/739))

### Other

- remove "authors" field in metadata ([#711](https://github.com/compio-rs/compio/pull/711))

## [0.10.0](https://github.com/compio-rs/compio/compare/v0.17.0...v0.18.0) - 2026-01-28

### Added

- *(driver,quic)* use synchrony ([#628](https://github.com/compio-rs/compio/pull/628))
- [**breaking**] fs & net feature ([#564](https://github.com/compio-rs/compio/pull/564))

### Other

- deploy docs ([#641](https://github.com/compio-rs/compio/pull/641))
- deny `rustdoc::broken_intra_doc_links` ([#574](https://github.com/compio-rs/compio/pull/574))

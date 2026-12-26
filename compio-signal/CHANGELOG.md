# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.10.2](https://github.com/compio-rs/compio/compare/compio-signal-v0.10.1...compio-signal-v0.10.2) - 2026-12-26

### Fixed

- *(signal)* roll back unix handler slab entry on registration error ([#1257](https://github.com/compio-rs/compio/pull/1257))

### Other

- *(deps)* bump rust-toolchain ([#1117](https://github.com/compio-rs/compio/pull/1117))

## 0.10.1 - 2026-09-27

### Other

- *(fmt)* apply new nightly rustfmt ([#1023](https://github.com/compio-rs/compio/pull/1023))

## 0.10.0 - 2026-05-27

### Other

- update Cargo.toml dependencies

## 0.10.0-rc.2 - 2026-05-15

### Other

- add more targets for docs.rs ([#896](https://github.com/compio-rs/compio/pull/896))

## 0.10.0-rc.1 - 2026-04-20

### Added

- *(signal,dispatcher)* [**breaking**] remove signalfd ([#794](https://github.com/compio-rs/compio/pull/794))
- *(runtime)* [**breaking**] remove event ([#707](https://github.com/compio-rs/compio/pull/707))

### Changed

- *(signal)* use half lock on unix ([#802](https://github.com/compio-rs/compio/pull/802))
- *(signal)* runtime agnostic ([#797](https://github.com/compio-rs/compio/pull/797))

### Fixed

- *(signal)* remove "lazy_cell" as a nightly feature ([#798](https://github.com/compio-rs/compio/pull/798))
- unused_features ([#739](https://github.com/compio-rs/compio/pull/739))

### Other

- remove "authors" field in metadata ([#711](https://github.com/compio-rs/compio/pull/711))

## [0.9.0](https://github.com/compio-rs/compio/compare/v0.17.0...v0.18.0) - 2026-01-28

### Added

- [**breaking**] fs & net feature ([#564](https://github.com/compio-rs/compio/pull/564))
- *(driver)* distinguish Read/Write & Recv/Send ([#567](https://github.com/compio-rs/compio/pull/567))

### Changed

- *(buf)* rename as_slice to as_init ([#594](https://github.com/compio-rs/compio/pull/594))
- set_buf_init ([#579](https://github.com/compio-rs/compio/pull/579))
- *(buf)* better IoBuf ([#555](https://github.com/compio-rs/compio/pull/555))

### Other

- deploy docs ([#641](https://github.com/compio-rs/compio/pull/641))
- deny `rustdoc::broken_intra_doc_links` ([#574](https://github.com/compio-rs/compio/pull/574))

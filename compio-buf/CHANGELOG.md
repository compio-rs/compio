# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.9.0-beta.3](https://github.com/compio-rs/compio/compare/compio-buf-v0.9.0-beta.2...compio-buf-v0.9.0-beta.3) - 2027-01-02

### Fixed

- *(buf)* uninit offset ([#1224](https://github.com/compio-rs/compio/pull/1224))

### Other

- *(deps)* update smallvec requirement from 1.13.2 to 2.0.0 ([#1274](https://github.com/compio-rs/compio/pull/1274))

## 0.9.0-beta.2 - 2026-11-29

### Changed

- *(buf,io)* use write_copy_of_slice for uninit copies ([#1085](https://github.com/compio-rs/compio/pull/1085))

### Fixed

- *(buf)* align Uninit view ([#1130](https://github.com/compio-rs/compio/pull/1130))
- *(buf)* mark maybe-uninit return unsafe ([#1128](https://github.com/compio-rs/compio/pull/1128))

### Other

- run compio-buf and compio-io tests under miri ([#1090](https://github.com/compio-rs/compio/pull/1090))
- *(deps)* bump rust-toolchain from nightly-2026-09-22 to nightly-2026-09-29 ([#1078](https://github.com/compio-rs/compio/pull/1078))

## 0.9.0-beta.1 - 2026-09-27

### Added

- *(buf)* make `IoBuf`, `SetLen`, and `IoBufMut` dyn-compatible ([#969](https://github.com/compio-rs/compio/pull/969))

### Changed

- cleanup dependencies ([#1066](https://github.com/compio-rs/compio/pull/1066))

### Fixed

- *(buf)* mutual recursive on memmap2 impl ([#1008](https://github.com/compio-rs/compio/pull/1008))

### Other

- *(fmt)* apply new nightly rustfmt ([#1023](https://github.com/compio-rs/compio/pull/1023))

## 0.8.3 - 2026-06-14

### Added

- *(buf,io)* sync with latest read-buf API ([#950](https://github.com/compio-rs/compio/pull/950))

## 0.8.2 - 2026-05-27

## 0.8.2-rc.1 - 2026-04-20

### Added

- *(buf)* add `ensure_init` for convenience ([#884](https://github.com/compio-rs/compio/pull/884))
- *(runtime)* [**breaking**] waker-based future combinator ([#825](https://github.com/compio-rs/compio/pull/825))
- organize features ([#822](https://github.com/compio-rs/compio/pull/822))
- *(buf)* add into_parts for BufResult ([#712](https://github.com/compio-rs/compio/pull/712))
- *(buf)* add support for memmap2 ([#684](https://github.com/compio-rs/compio/pull/684))

### Fixed

- unused_features ([#739](https://github.com/compio-rs/compio/pull/739))

### Other

- remove cross-rs ([#841](https://github.com/compio-rs/compio/pull/841))
- remove "authors" field in metadata ([#711](https://github.com/compio-rs/compio/pull/711))

## [0.8.0](https://github.com/compio-rs/compio/compare/v0.17.0...v0.18.0) - 2026-01-28

### Added

- *(io)* [**breaking**] support generic buffer for `Framed` ([#642](https://github.com/compio-rs/compio/pull/642))
- *(driver,poll)* multi fd ([#623](https://github.com/compio-rs/compio/pull/623))
- *(buf)* add `reserve{,exact}` to `IoBufMut` ([#578](https://github.com/compio-rs/compio/pull/578))
- [**breaking**] fs & net feature ([#564](https://github.com/compio-rs/compio/pull/564))
- *(buf)* make BufResult compatible with more Result types ([#569](https://github.com/compio-rs/compio/pull/569))

### Changed

- *(buf)* rename as_slice to as_init ([#594](https://github.com/compio-rs/compio/pull/594))
- set_buf_init ([#579](https://github.com/compio-rs/compio/pull/579))
- *(buf)* better IoBuf ([#555](https://github.com/compio-rs/compio/pull/555))

### Fixed

- *(buf,driver)* safety around `set_len` ([#585](https://github.com/compio-rs/compio/pull/585))
- *(buf)* `BorrowedCursor::advance` is unsafe ([#558](https://github.com/compio-rs/compio/pull/558))

### Other

- deploy docs ([#641](https://github.com/compio-rs/compio/pull/641))
- deny `rustdoc::broken_intra_doc_links` ([#574](https://github.com/compio-rs/compio/pull/574))
- fix broken builds ([#562](https://github.com/compio-rs/compio/pull/562))

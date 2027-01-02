# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.20.0-beta.3](https://github.com/compio-rs/compio/compare/v0.20.0-beta.2...v0.20.0-beta.3) - 2027-01-02

### Added

- *(runtime,fs,process)* implement fixed io ([#1269](https://github.com/compio-rs/compio/pull/1269))
- *(ws,quic,tls)* [**breaking**] remove deprecated ring ([#1185](https://github.com/compio-rs/compio/pull/1185))

### Changed

- *(io,runtime)* [**breaking**] move runtime-bound IO traits to compio-runtime ([#1267](https://github.com/compio-rs/compio/pull/1267))
- [**breaking**] blocking pool ([#1201](https://github.com/compio-rs/compio/pull/1201))

### Other

- *(executor,runtime)* [**breaking**] adapt task polling to a target tick duration ([#1199](https://github.com/compio-rs/compio/pull/1199))

## [0.20.0-beta.2](https://github.com/compio-rs/compio/compare/v0.20.0-beta.1...v0.20.0-beta.2) - 2026-11-29

### Added

- *(net,quic)* move UDP GSO/GRO into compio-net ([#1050](https://github.com/compio-rs/compio/pull/1050))
- *(io,runtime,tls)* tokio::io traits on compat streams and PollFd ([#1120](https://github.com/compio-rs/compio/pull/1120))
- *(dispatcher)* take AsyncFnOnce in dispatch ([#1115](https://github.com/compio-rs/compio/pull/1115))

### Fixed

- *(buf)* mark maybe-uninit return unsafe ([#1128](https://github.com/compio-rs/compio/pull/1128))

### Other

- state that there is no MSRV guarantee ([#1081](https://github.com/compio-rs/compio/pull/1081))
- *(deps)* bump rust-toolchain from nightly-2026-09-22 to nightly-2026-09-29 ([#1078](https://github.com/compio-rs/compio/pull/1078))

## [0.20.0-beta.1](https://github.com/compio-rs/compio/compare/v0.19.1...v0.20.0-beta.1) - 2026-09-27

### Added

- *(macros)* install the console subscriber before `block_on` ([#1020](https://github.com/compio-rs/compio/pull/1020))
- *(term)* init ([#1017](https://github.com/compio-rs/compio/pull/1017))
- *(runtime,tls,ws)* [**breaking**] use PollFd in TLS ([#1012](https://github.com/compio-rs/compio/pull/1012))
- forward the console feature, document observing compio ([#1006](https://github.com/compio-rs/compio/pull/1006))
- *(actor)* init ([#1000](https://github.com/compio-rs/compio/pull/1000))
- *(buf)* make `IoBuf`, `SetLen`, and `IoBufMut` dyn-compatible ([#969](https://github.com/compio-rs/compio/pull/969))

### Changed

- cleanup dependencies ([#1066](https://github.com/compio-rs/compio/pull/1066))

### Other

- update quick start in crate docs ([#1052](https://github.com/compio-rs/compio/pull/1052))
- fix discrod link ([#985](https://github.com/compio-rs/compio/pull/985))

## [0.19.1](https://github.com/compio-rs/compio/compare/v0.19.0...v0.19.1) - 2026-06-14

### Added

- *(runtime)* poll-based API for PollFd ([#944](https://github.com/compio-rs/compio/pull/944))

## [0.19.0](https://github.com/compio-rs/compio/compare/v0.19.0-rc.2...v0.19.0) - 2026-05-27

### Added

- *(macros)* builder params ([#926](https://github.com/compio-rs/compio/pull/926))

## [0.19.0-rc.2](https://github.com/compio-rs/compio/compare/v0.19.0-rc.1...v0.19.0-rc.2) - 2026-05-15

### Added

- *(compat)* runtime compatibility layers ([#920](https://github.com/compio-rs/compio/pull/920))
- *(driver,executor,runtime)* [**breaking**] remove notify-always ([#902](https://github.com/compio-rs/compio/pull/902))

### Fixed

- *(bench)* avoid testing allocations ([#905](https://github.com/compio-rs/compio/pull/905))
- *(bench)* monoio unix listener ([#890](https://github.com/compio-rs/compio/pull/890))

### Other

- add more targets for docs.rs ([#896](https://github.com/compio-rs/compio/pull/896))

## [0.19.0-rc.1](https://github.com/compio-rs/compio/compare/v0.18.0...v0.19.0-rc.1) - 2026-04-20

### Added

- *(net, driver, buf)* support socket state ([#861](https://github.com/compio-rs/compio/pull/861))
- *(runtime)* [**breaking**] waker-based future combinator ([#825](https://github.com/compio-rs/compio/pull/825))
- organize features ([#822](https://github.com/compio-rs/compio/pull/822))
- *(io)* add traits for reading/writing with ancillary data ([#717](https://github.com/compio-rs/compio/pull/717))
- [**breaking**] compio-executor ([#790](https://github.com/compio-rs/compio/pull/790))
- *(io)* fix ancillary API to avoid UB ([#737](https://github.com/compio-rs/compio/pull/737))
- *(ws)* futures compat ([#713](https://github.com/compio-rs/compio/pull/713))
- *(tls)* support py-dynamic-openssl ([#700](https://github.com/compio-rs/compio/pull/700))
- *(runtime)* [**breaking**] remove event ([#707](https://github.com/compio-rs/compio/pull/707))
- *(fs)* dirfd support ([#703](https://github.com/compio-rs/compio/pull/703))
- *(driver,unix)* [**breaking**] support dirfd relative fs ops ([#699](https://github.com/compio-rs/compio/pull/699))
- *(buf)* add support for memmap2 ([#684](https://github.com/compio-rs/compio/pull/684))

### Changed

- *(ws)* [**breaking**] futures compat ([#875](https://github.com/compio-rs/compio/pull/875))
- [**breaking**] use rustix ([#876](https://github.com/compio-rs/compio/pull/876))
- [**breaking**] rename all "canceled" to "cancelled" ([#826](https://github.com/compio-rs/compio/pull/826))
- [**breaking**] buffer pool & managed IO ([#820](https://github.com/compio-rs/compio/pull/820))

### Fixed

- *(driver)* test cancel for windows ([#881](https://github.com/compio-rs/compio/pull/881))
- *(signal)* remove "lazy_cell" as a nightly feature ([#798](https://github.com/compio-rs/compio/pull/798))
- unused_features ([#739](https://github.com/compio-rs/compio/pull/739))
- *(driver,unix)* `set_result` for `OpenFile` & `CreateSocket` ([#701](https://github.com/compio-rs/compio/pull/701))
- *(driver)* statx on musl ([#669](https://github.com/compio-rs/compio/pull/669))
- *(driver)* the fusion driver with polling variant ([#670](https://github.com/compio-rs/compio/pull/670))

### Other

- update README on why not tokio ([#846](https://github.com/compio-rs/compio/pull/846))
- add discord badge ([#733](https://github.com/compio-rs/compio/pull/733))
- remove "authors" field in metadata ([#711](https://github.com/compio-rs/compio/pull/711))
- make event and time inline ([#688](https://github.com/compio-rs/compio/pull/688))
- *(deps)* update rand requirement from 0.9.0 to 0.10.0 ([#671](https://github.com/compio-rs/compio/pull/671))

## [0.18.0](https://github.com/compio-rs/compio/compare/v0.17.0...v0.18.0) - 2026-01-28

### Added

- *(runtime)* future combinator ([#639](https://github.com/compio-rs/compio/pull/639))
- *(driver,quic)* use synchrony ([#628](https://github.com/compio-rs/compio/pull/628))
- [**breaking**] fs & net feature ([#564](https://github.com/compio-rs/compio/pull/564))

### Changed

- *(io)* [**breaking**] use synchrony for split ([#640](https://github.com/compio-rs/compio/pull/640))
- *(buf)* rename as_slice to as_init ([#594](https://github.com/compio-rs/compio/pull/594))
- set_buf_init ([#579](https://github.com/compio-rs/compio/pull/579))
- *(driver,runtime)* merge overlapped and flags into unified `Extra` ([#559](https://github.com/compio-rs/compio/pull/559))
- *(buf)* better IoBuf ([#555](https://github.com/compio-rs/compio/pull/555))

### Fixed

- *(bench)* replace `read-all` throughput with TOTAL_SIZE ([#561](https://github.com/compio-rs/compio/pull/561))

### Other

- deploy docs ([#641](https://github.com/compio-rs/compio/pull/641))
- deny `rustdoc::broken_intra_doc_links` ([#574](https://github.com/compio-rs/compio/pull/574))
- fix broken builds ([#562](https://github.com/compio-rs/compio/pull/562))

# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.11.0-beta.3](https://github.com/compio-rs/compio/compare/compio-tls-v0.11.0-beta.2...compio-tls-v0.11.0-beta.3) - 2027-01-02

### Added

- *(ws,quic,tls)* [**breaking**] remove deprecated ring ([#1185](https://github.com/compio-rs/compio/pull/1185))

### Fixed

- *(tls)* finish handshake and flush when native/openssl handshake completes immediately ([#1268](https://github.com/compio-rs/compio/pull/1268))
- *(tls,quic,ws)* ignore deprecated warnings from rustls ([#1182](https://github.com/compio-rs/compio/pull/1182))

### Other

- [feat] two methods are added to expose TlsStream ([#1163](https://github.com/compio-rs/compio/pull/1163))

## 0.11.0-beta.2 - 2026-11-29

### Added

- *(io,runtime,tls)* tokio::io traits on compat streams and PollFd ([#1120](https://github.com/compio-rs/compio/pull/1120))

### Changed

- *(driver,net)* [**breaking**] socket state ([#1133](https://github.com/compio-rs/compio/pull/1133))

## 0.11.0-beta.1 - 2026-09-27

### Added

- *(runtime,tls,ws)* [**breaking**] use PollFd in TLS ([#1012](https://github.com/compio-rs/compio/pull/1012))
- *(buf)* make `IoBuf`, `SetLen`, and `IoBufMut` dyn-compatible ([#969](https://github.com/compio-rs/compio/pull/969))

### Changed

- cleanup dependencies ([#1066](https://github.com/compio-rs/compio/pull/1066))

## 0.10.0 - 2026-05-27

### Other

- check android & ios ([#922](https://github.com/compio-rs/compio/pull/922))

## 0.10.0-rc.2 - 2026-05-15

### Other

- updated the following local packages: compio-io, compio-runtime, compio-macros, compio-net

## 0.10.0-rc.1 - 2026-04-20

### Added

- *(io,tls)* [**breaking**] require `Splittable` for `AsyncStream` ([#874](https://github.com/compio-rs/compio/pull/874))
- *(tls)* futures compat ([#868](https://github.com/compio-rs/compio/pull/868))
- *(tls,fs)* fix tests ([#757](https://github.com/compio-rs/compio/pull/757))
- *(tls)* support py-dynamic-openssl ([#700](https://github.com/compio-rs/compio/pull/700))
- *(tls)* add LazyConfigAcceptor for rustls ([#686](https://github.com/compio-rs/compio/pull/686))

### Changed

- *(ws)* [**breaking**] futures compat ([#875](https://github.com/compio-rs/compio/pull/875))
- [**breaking**] buffer pool & managed IO ([#820](https://github.com/compio-rs/compio/pull/820))
- *(io,tls,ws)* [**breaking**] use pin-project-lite ([#720](https://github.com/compio-rs/compio/pull/720))

### Fixed

- *(net)* handle shutdown errors ([#808](https://github.com/compio-rs/compio/pull/808))
- *(tls)* use badssl as test target ([#753](https://github.com/compio-rs/compio/pull/753))
- unused_features ([#739](https://github.com/compio-rs/compio/pull/739))
- *(tls,io)* multiple native-tls issues ([#698](https://github.com/compio-rs/compio/pull/698))
- *(tls)* example.com tls misconfigured ([#692](https://github.com/compio-rs/compio/pull/692))
- *(driver)* statx on musl ([#669](https://github.com/compio-rs/compio/pull/669))

### Other

- *(tls)* a local self-signed server ([#829](https://github.com/compio-rs/compio/pull/829))
- remove "authors" field in metadata ([#711](https://github.com/compio-rs/compio/pull/711))

## [0.9.0](https://github.com/compio-rs/compio/compare/v0.17.0...v0.18.0) - 2026-01-28

### Added

- [**breaking**] fs & net feature ([#564](https://github.com/compio-rs/compio/pull/564))

### Changed

- *(buf)* rename as_slice to as_init ([#594](https://github.com/compio-rs/compio/pull/594))
- set_buf_init ([#579](https://github.com/compio-rs/compio/pull/579))
- *(buf)* better IoBuf ([#555](https://github.com/compio-rs/compio/pull/555))

### Other

- deploy docs ([#641](https://github.com/compio-rs/compio/pull/641))
- deny `rustdoc::broken_intra_doc_links` ([#574](https://github.com/compio-rs/compio/pull/574))
- fix intra doc links ([#554](https://github.com/compio-rs/compio/pull/554))

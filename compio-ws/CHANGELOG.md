# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.5.0-beta.3](https://github.com/compio-rs/compio/compare/compio-ws-v0.5.0-beta.2...compio-ws-v0.5.0-beta.3) - 2027-01-02

### Added

- *(ws,quic,tls)* [**breaking**] remove deprecated ring ([#1185](https://github.com/compio-rs/compio/pull/1185))

### Fixed

- *(ws)* avoid stuck flush error loop and premature is_terminated in WebSocketStream ([#1264](https://github.com/compio-rs/compio/pull/1264))
- *(tls,quic,ws)* ignore deprecated warnings from rustls ([#1182](https://github.com/compio-rs/compio/pull/1182))

## 0.5.0-beta.2 - 2026-11-29

### Changed

- *(driver,net)* [**breaking**] socket state ([#1133](https://github.com/compio-rs/compio/pull/1133))

## 0.5.0-beta.1 - 2026-09-27

### Added

- *(runtime,tls,ws)* [**breaking**] use PollFd in TLS ([#1012](https://github.com/compio-rs/compio/pull/1012))

### Other

- *(fmt)* apply new nightly rustfmt ([#1023](https://github.com/compio-rs/compio/pull/1023))
- *(deps)* update tungstenite requirement ([#975](https://github.com/compio-rs/compio/pull/975))

## 0.4.0 - 2026-05-27

### Added

- *(log)* reduce unused warnings ([#924](https://github.com/compio-rs/compio/pull/924))

### Other

- check android & ios ([#922](https://github.com/compio-rs/compio/pull/922))

## 0.4.0-rc.2 - 2026-05-15

### Fixed

- *(ws)* warning if log disabled ([#904](https://github.com/compio-rs/compio/pull/904))

## 0.4.0-rc.1 - 2026-04-20

### Added

- *(io,tls)* [**breaking**] require `Splittable` for `AsyncStream` ([#874](https://github.com/compio-rs/compio/pull/874))
- *(ws)* futures compat ([#713](https://github.com/compio-rs/compio/pull/713))

### Changed

- *(ws)* [**breaking**] futures compat ([#875](https://github.com/compio-rs/compio/pull/875))
- *(net)* [**breaking**] add TcpSocket & UnixSocket ([#817](https://github.com/compio-rs/compio/pull/817))
- [**breaking**] buffer pool & managed IO ([#820](https://github.com/compio-rs/compio/pull/820))
- *(io,tls,ws)* [**breaking**] use pin-project-lite ([#720](https://github.com/compio-rs/compio/pull/720))

### Fixed

- unused_features ([#739](https://github.com/compio-rs/compio/pull/739))
- *(tls)* example.com tls misconfigured ([#692](https://github.com/compio-rs/compio/pull/692))
- *(driver)* statx on musl ([#669](https://github.com/compio-rs/compio/pull/669))

### Other

- address sanitizer for Linux ([#814](https://github.com/compio-rs/compio/pull/814))
- *(ws)* handle messages gracefully ([#812](https://github.com/compio-rs/compio/pull/812))
- *(deps)* update tungstenite to 0.29.0 ([#786](https://github.com/compio-rs/compio/pull/786))
- remove "authors" field in metadata ([#711](https://github.com/compio-rs/compio/pull/711))

## [0.3.0](https://github.com/compio-rs/compio/compare/v0.17.0...v0.18.0) - 2026-01-28

### Added

- *(net)* [**breaking**] add `SocketOpts` support for all sockets ([#573](https://github.com/compio-rs/compio/pull/573))
- [**breaking**] fs & net feature ([#564](https://github.com/compio-rs/compio/pull/564))

### Other

- deploy docs ([#641](https://github.com/compio-rs/compio/pull/641))
- deny `rustdoc::broken_intra_doc_links` ([#574](https://github.com/compio-rs/compio/pull/574))
- fix broken builds ([#562](https://github.com/compio-rs/compio/pull/562))

# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.9.0-beta.3](https://github.com/compio-rs/compio/compare/compio-quic-v0.9.0-beta.2...compio-quic-v0.9.0-beta.3) - 2026-12-26

### Added

- *(quic)* add Connection::recv_datagrams ([#1254](https://github.com/compio-rs/compio/pull/1254))
- *(quic)* re-export RttEstimator, TransportError and rustls ([#1255](https://github.com/compio-rs/compio/pull/1255))
- *(quic)* [**breaking**] update h3 to 0.0.9, h3-datagram to 0.0.3 ([#1234](https://github.com/compio-rs/compio/pull/1234))
- *(ws,quic,tls)* [**breaking**] remove deprecated ring ([#1185](https://github.com/compio-rs/compio/pull/1185))

### Changed

- *(quic)* rework endpoint driver and shutdown ([#1247](https://github.com/compio-rs/compio/pull/1247))
- *(quic)* drive connection sequentially and pipeline transmits ([#1240](https://github.com/compio-rs/compio/pull/1240))
- [**breaking**] blocking pool ([#1201](https://github.com/compio-rs/compio/pull/1201))

### Fixed

- *(quic)* connection handle lifetimes ([#1259](https://github.com/compio-rs/compio/pull/1259))
- *(quic)* reserve read_to_end buffers against the written length ([#1260](https://github.com/compio-rs/compio/pull/1260))
- *(quic)* deduplicate connection waker registrations ([#1249](https://github.com/compio-rs/compio/pull/1249))
- *(quic)* skip truncated datagrams ([#1244](https://github.com/compio-rs/compio/pull/1244))
- *(quic)* poll driver sources in a fixed order ([#1218](https://github.com/compio-rs/compio/pull/1218))
- *(quic)* dropping `closed()` no longer cancels the connection ([#1220](https://github.com/compio-rs/compio/pull/1220))
- *(quic)* read time from the runtime's clock ([#1221](https://github.com/compio-rs/compio/pull/1221))
- *(tls,quic,ws)* ignore deprecated warnings from rustls ([#1182](https://github.com/compio-rs/compio/pull/1182))

## 0.9.0-beta.2 - 2026-11-29

### Added

- *(quic)* sync with quinn 0.11.x ([#1162](https://github.com/compio-rs/compio/pull/1162))
- *(net,quic)* move UDP GSO/GRO into compio-net ([#1050](https://github.com/compio-rs/compio/pull/1050))
- *(quic)* add SendStream::poll_stopped ([#1125](https://github.com/compio-rs/compio/pull/1125))
- *(dispatcher)* take AsyncFnOnce in dispatch ([#1115](https://github.com/compio-rs/compio/pull/1115))

### Changed

- *(quic)* read IPV6_V6ONLY through socket2 ([#1084](https://github.com/compio-rs/compio/pull/1084))

### Fixed

- *(driver,iocp)* report Winsock error codes for socket operations ([#1146](https://github.com/compio-rs/compio/pull/1146))
- *(buf)* mark maybe-uninit return unsafe ([#1128](https://github.com/compio-rs/compio/pull/1128))
- *(quic)* invert may_fragment polarity ([#1071](https://github.com/compio-rs/compio/pull/1071))
- *(quic)* ignore empty UDP datagrams in endpoint ([#1070](https://github.com/compio-rs/compio/pull/1070))

### Other

- *(deps)* bump rust-toolchain ([#1117](https://github.com/compio-rs/compio/pull/1117))

## 0.9.0-beta.1 - 2026-09-27

### Added

- name the tasks the crates spawn ([#1004](https://github.com/compio-rs/compio/pull/1004))
- *(buf)* make `IoBuf`, `SetLen`, and `IoBufMut` dyn-compatible ([#969](https://github.com/compio-rs/compio/pull/969))

### Fixed

- *(quic)* inverted assert in SendStreamUnframed ([#992](https://github.com/compio-rs/compio/pull/992))
- semicolon_in_expressions_from_macros ([#977](https://github.com/compio-rs/compio/pull/977))

### Other

- *(quic)* update readme ([#1051](https://github.com/compio-rs/compio/pull/1051))
- *(fmt)* apply new nightly rustfmt ([#1023](https://github.com/compio-rs/compio/pull/1023))
- bump cfg_aliases ([#980](https://github.com/compio-rs/compio/pull/980))

## 0.8.0 - 2026-05-27

### Added

- *(log)* reduce unused warnings ([#924](https://github.com/compio-rs/compio/pull/924))

## 0.8.0-rc.2 - 2026-05-15

### Other

- add more targets for docs.rs ([#896](https://github.com/compio-rs/compio/pull/896))

## 0.8.0-rc.1 - 2026-04-20

### Added

- [**breaking**] compio-executor ([#790](https://github.com/compio-rs/compio/pull/790))
- *(io)* fix ancillary API to avoid UB ([#737](https://github.com/compio-rs/compio/pull/737))
- export more error types ([#782](https://github.com/compio-rs/compio/pull/782))
- add support try_recv_datagram ([#744](https://github.com/compio-rs/compio/pull/744))
- *(quic)* [**breaking**] sync with quinn ([#689](https://github.com/compio-rs/compio/pull/689))

### Changed

- *(io,quic)* move quic Ancillary to io ([#734](https://github.com/compio-rs/compio/pull/734))
- *(io,net)* move cmsg to io ancillary ([#730](https://github.com/compio-rs/compio/pull/730))
- *(quic)* `Endpoint` ([#663](https://github.com/compio-rs/compio/pull/663))

### Fixed

- *(quic)* drop connection explicitly ([#827](https://github.com/compio-rs/compio/pull/827))
- *(quic)* test requires synchrony/async-flag ([#823](https://github.com/compio-rs/compio/pull/823))
- unused_features ([#739](https://github.com/compio-rs/compio/pull/739))
- *(tls)* example.com tls misconfigured ([#692](https://github.com/compio-rs/compio/pull/692))

### Other

- *(tls)* a local self-signed server ([#829](https://github.com/compio-rs/compio/pull/829))
- *(quic)* avoid shutting down early ([#818](https://github.com/compio-rs/compio/pull/818))
- *(quic)* shutdown endpoints ([#813](https://github.com/compio-rs/compio/pull/813))
- remove "authors" field in metadata ([#711](https://github.com/compio-rs/compio/pull/711))
- *(deps)* update rand requirement from 0.9.0 to 0.10.0 ([#671](https://github.com/compio-rs/compio/pull/671))

## [0.7.0](https://github.com/compio-rs/compio/compare/v0.17.0...v0.18.0) - 2026-01-28

### Added

- *(driver,quic)* use synchrony ([#628](https://github.com/compio-rs/compio/pull/628))
- *(quic)* sync recent changes from quinn-udp ([#592](https://github.com/compio-rs/compio/pull/592))
- [**breaking**] fs & net feature ([#564](https://github.com/compio-rs/compio/pull/564))

### Changed

- *(quic)* [**breaking**] redesign IO APIs ([#593](https://github.com/compio-rs/compio/pull/593))
- *(buf)* rename as_slice to as_init ([#594](https://github.com/compio-rs/compio/pull/594))
- set_buf_init ([#579](https://github.com/compio-rs/compio/pull/579))
- *(buf)* better IoBuf ([#555](https://github.com/compio-rs/compio/pull/555))

### Fixed

- *(net,quic)* init with uninit data for CMsgBuilder ([#583](https://github.com/compio-rs/compio/pull/583))

### Other

- deploy docs ([#641](https://github.com/compio-rs/compio/pull/641))
- *(quic)* optimization ([#588](https://github.com/compio-rs/compio/pull/588))
- deny `rustdoc::broken_intra_doc_links` ([#574](https://github.com/compio-rs/compio/pull/574))

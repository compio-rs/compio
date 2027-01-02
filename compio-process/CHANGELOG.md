# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.10.0-beta.2](https://github.com/compio-rs/compio/compare/compio-process-v0.10.0-beta.1...compio-process-v0.10.0-beta.2) - 2027-01-02

### Added

- *(runtime,fs,process)* implement fixed io ([#1269](https://github.com/compio-rs/compio/pull/1269))

### Changed

- *(io,runtime)* [**breaking**] move runtime-bound IO traits to compio-runtime ([#1267](https://github.com/compio-rs/compio/pull/1267))

### Fixed

- *(process)* drop stdin in wait_with_output and clarify output docs ([#1263](https://github.com/compio-rs/compio/pull/1263))

## 0.10.0-beta.1 - 2026-09-27

### Added

- name the tasks the crates spawn ([#1004](https://github.com/compio-rs/compio/pull/1004))

## 0.9.1 - 2026-05-27

### Changed

- replace `cfg_if` with `cfg_select` ([#925](https://github.com/compio-rs/compio/pull/925))

## 0.9.1-rc.1 - 2026-05-15

### Other

- add more targets for docs.rs ([#896](https://github.com/compio-rs/compio/pull/896))

## 0.9.0-rc.1 - 2026-04-20

### Added

- [**breaking**] compio-executor ([#790](https://github.com/compio-rs/compio/pull/790))

### Changed

- *(driver)* require Default for Control ([#859](https://github.com/compio-rs/compio/pull/859))
- [**breaking**] rename all "canceled" to "cancelled" ([#826](https://github.com/compio-rs/compio/pull/826))
- [**breaking**] buffer pool & managed IO ([#820](https://github.com/compio-rs/compio/pull/820))
- *(driver)* get rid of pin ([#758](https://github.com/compio-rs/compio/pull/758))

### Fixed

- unused_features ([#739](https://github.com/compio-rs/compio/pull/739))

### Other

- remove "authors" field in metadata ([#711](https://github.com/compio-rs/compio/pull/711))

## [0.8.0](https://github.com/compio-rs/compio/compare/v0.17.0...v0.18.0) - 2026-01-28

### Added

- [**breaking**] fs & net feature ([#564](https://github.com/compio-rs/compio/pull/564))
- *(driver)* distinguish Read/Write & Recv/Send ([#567](https://github.com/compio-rs/compio/pull/567))

### Changed

- *(runtime)* [**breaking**] submit future ([#632](https://github.com/compio-rs/compio/pull/632))
- *(driver,runtime)* merge overlapped and flags into unified `Extra` ([#559](https://github.com/compio-rs/compio/pull/559))

### Fixed

- *(buf,driver)* safety around `set_len` ([#585](https://github.com/compio-rs/compio/pull/585))

### Other

- deploy docs ([#641](https://github.com/compio-rs/compio/pull/641))
- deny `rustdoc::broken_intra_doc_links` ([#574](https://github.com/compio-rs/compio/pull/574))

# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.0-beta.3](https://github.com/compio-rs/compio/compare/compio-executor-v0.2.0-beta.2...compio-executor-v0.2.0-beta.3) - 2027-01-02

### Changed

- [**breaking**] blocking pool ([#1201](https://github.com/compio-rs/compio/pull/1201))

### Fixed

- *(ci)* iDroid cannot find the correct python framework ([#1277](https://github.com/compio-rs/compio/pull/1277))
- *(executor)* drop detached results before the last waker is released ([#1239](https://github.com/compio-rs/compio/pull/1239))
- *(executor)* waker re-entrant ([#1213](https://github.com/compio-rs/compio/pull/1213))
- *(executor)* account for remote wakes discarded by clear ([#1203](https://github.com/compio-rs/compio/pull/1203))
- *(executor)* race condition in remote join handle ([#1186](https://github.com/compio-rs/compio/pull/1186))

### Other

- *(executor,runtime)* [**breaking**] adapt task polling to a target tick duration ([#1199](https://github.com/compio-rs/compio/pull/1199))
- *(executor)* remove the cold task list ([#1189](https://github.com/compio-rs/compio/pull/1189))
- *(executor)* fix docs.rs badge label in README ([#1170](https://github.com/compio-rs/compio/pull/1170))

## 0.2.0-beta.2 - 2026-11-29

### Added

- *(runtime)* add num_alive_tasks methods ([#1077](https://github.com/compio-rs/compio/pull/1077))

### Fixed

- *(executor)* drop tasks outside the queue borrow in clear ([#1113](https://github.com/compio-rs/compio/pull/1113))
- *(executor)* use the tick budget for newly woken tasks ([#1116](https://github.com/compio-rs/compio/pull/1116))
- *(executor)* no abort in Remote::schedule while unwinding ([#1095](https://github.com/compio-rs/compio/pull/1095))

## 0.2.0-beta.1 - 2026-09-27

### Added

- *(macros)* install the console subscriber before `block_on` ([#1020](https://github.com/compio-rs/compio/pull/1020))
- name the tasks the crates spawn ([#1004](https://github.com/compio-rs/compio/pull/1004))
- *(executor)* instrument tasks for tokio-console ([#987](https://github.com/compio-rs/compio/pull/987))

### Changed

- *(executor,runtime)* [**breaking**] remove deprecated sync_queue_size ([#1048](https://github.com/compio-rs/compio/pull/1048))

### Fixed

- *(executor)* prevent Waker from blocking ([#1044](https://github.com/compio-rs/compio/pull/1044)) ([#1045](https://github.com/compio-rs/compio/pull/1045))
- *(runtime,executor)* re-export JoinError ([#1005](https://github.com/compio-rs/compio/pull/1005))

### Other

- *(fmt)* apply new nightly rustfmt ([#1023](https://github.com/compio-rs/compio/pull/1023))
- format the cfg_select! bodies ([#990](https://github.com/compio-rs/compio/pull/990))
- *(executor)* skip empty sync-queue drain with a pending counter ([#976](https://github.com/compio-rs/compio/pull/976))

## 0.1.3 - 2026-07-06

### Added

- *(executor)* implement is_finished for JoinHandle ([#958](https://github.com/compio-rs/compio/pull/958))

## 0.1.2 - 2026-06-14

### Fixed

- *(executor)* remove is_scheduling() guard from Remote::schedule ([#949](https://github.com/compio-rs/compio/pull/949))

## [0.1.1](https://github.com/compio-rs/compio/compare/compio-executor-v0.1.0...compio-executor-v0.1.1) - 2026-06-01

### Fixed

- *(executor)* reduce panic on drop ([#937](https://github.com/compio-rs/compio/pull/937))

## 0.1.0 - 2026-05-27

### Changed

- replace `cfg_if` with `cfg_select` ([#925](https://github.com/compio-rs/compio/pull/925))

## 0.1.0-rc.2 - 2026-05-15

### Added

- *(driver,executor,runtime)* [**breaking**] remove notify-always ([#902](https://github.com/compio-rs/compio/pull/902))
- *(executor)* implement `std::io::Error` conversion for `JoinError` ([#918](https://github.com/compio-rs/compio/pull/918))

### Fixed

- *(executor)* avoid abort on drop ([#901](https://github.com/compio-rs/compio/pull/901))

## 0.1.0-rc.1 - 2026-04-20

### Added

- [**breaking**] compio-executor ([#790](https://github.com/compio-rs/compio/pull/790))

### Changed

- *(executor)* [**breaking**] v3 ([#840](https://github.com/compio-rs/compio/pull/840))
- [**breaking**] rename all "canceled" to "cancelled" ([#826](https://github.com/compio-rs/compio/pull/826))

### Fixed

- *(executor)* uaf ([#850](https://github.com/compio-rs/compio/pull/850))

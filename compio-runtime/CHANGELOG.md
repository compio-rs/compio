# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.13.0-beta.3](https://github.com/compio-rs/compio/compare/compio-runtime-v0.13.0-beta.2...compio-runtime-v0.13.0-beta.3) - 2027-01-02

### Added

- *(runtime,fs,process)* implement fixed io ([#1269](https://github.com/compio-rs/compio/pull/1269))
- *(runtime)* [**breaking**] fixed buffer ([#1250](https://github.com/compio-rs/compio/pull/1250))
- *(driver/iour)* expose the remaining io-uring setup flags ([#1198](https://github.com/compio-rs/compio/pull/1198))
- *(driver)* unbounded asyncify
- *(runtime)* yield_now ([#1188](https://github.com/compio-rs/compio/pull/1188))
- *(runtime)* add pluggable Clock trait and time::Instant ([#1179](https://github.com/compio-rs/compio/pull/1179))

### Changed

- *(io,runtime)* [**breaking**] move runtime-bound IO traits to compio-runtime ([#1267](https://github.com/compio-rs/compio/pull/1267))
- [**breaking**] blocking pool ([#1201](https://github.com/compio-rs/compio/pull/1201))

### Fixed

- *(runtime)* prune expired cancellation registrations ([#1193](https://github.com/compio-rs/compio/pull/1193))

### Other

- *(runtime)* avoid redundant PollFd syscalls ([#1252](https://github.com/compio-rs/compio/pull/1252))
- *(executor,runtime)* [**breaking**] adapt task polling to a target tick duration ([#1199](https://github.com/compio-rs/compio/pull/1199))
- *(runtime)* avoid duplicate waker updates in multishot polls ([#1194](https://github.com/compio-rs/compio/pull/1194))
- *(runtime)* poll timers with one lookup and an unwrapped waker ([#1192](https://github.com/compio-rs/compio/pull/1192))

## 0.13.0-beta.2 - 2026-11-29

### Added

- *(io,runtime,tls)* tokio::io traits on compat streams and PollFd ([#1120](https://github.com/compio-rs/compio/pull/1120))
- *(runtime)* add num_alive_tasks methods ([#1077](https://github.com/compio-rs/compio/pull/1077))

### Changed

- *(runtime)* use rustix CpuSet for CPU affinity ([#1083](https://github.com/compio-rs/compio/pull/1083))

### Fixed

- *(runtime)* identify ExtWaker by static vtable address ([#1094](https://github.com/compio-rs/compio/pull/1094))

### Other

- *(deps)* bump rust-toolchain ([#1117](https://github.com/compio-rs/compio/pull/1117))
- *(deps)* bump rust-toolchain ([#1108](https://github.com/compio-rs/compio/pull/1108))
- *(runtime)* clarify what spawn_at's meta is for ([#1086](https://github.com/compio-rs/compio/pull/1086))
- *(runtime)* fix spawn_blocking docs ([#1087](https://github.com/compio-rs/compio/pull/1087))
- *(compio-runtime)* assert no livelock on remote wakeup ([#989](https://github.com/compio-rs/compio/pull/989))

## 0.13.0-beta.1 - 2026-09-27

### Added

- *(rt)* multi stream submission factory ([#1016](https://github.com/compio-rs/compio/pull/1016))
- *(runtime,tls,ws)* [**breaking**] use PollFd in TLS ([#1012](https://github.com/compio-rs/compio/pull/1012))
- *(actor)* init ([#1000](https://github.com/compio-rs/compio/pull/1000))
- *(runtime)* forward the console instrumentation ([#1001](https://github.com/compio-rs/compio/pull/1001))
- *(runtime)* [**breaking**] complete AsyncWrite for PollFd ([#993](https://github.com/compio-rs/compio/pull/993))
- *(buf)* make `IoBuf`, `SetLen`, and `IoBufMut` dyn-compatible ([#969](https://github.com/compio-rs/compio/pull/969))

### Changed

- *(executor,runtime)* [**breaking**] remove deprecated sync_queue_size ([#1048](https://github.com/compio-rs/compio/pull/1048))
- *(runtime)* timer ([#995](https://github.com/compio-rs/compio/pull/995))

### Fixed

- *(executor)* prevent Waker from blocking ([#1044](https://github.com/compio-rs/compio/pull/1044)) ([#1045](https://github.com/compio-rs/compio/pull/1045))
- *(runtime)* invalid param for PollFd on Windows ([#999](https://github.com/compio-rs/compio/pull/999))
- *(runtime,executor)* re-export JoinError ([#1005](https://github.com/compio-rs/compio/pull/1005))
- *(runtime)* eager timers, add `Sleep`, `Timeout` ([#991](https://github.com/compio-rs/compio/pull/991))

### Other

- *(runtime)* drain due timers with extract_if instead of split_off ([#1072](https://github.com/compio-rs/compio/pull/1072))
- *(fmt)* apply new nightly rustfmt ([#1023](https://github.com/compio-rs/compio/pull/1023))

## 0.12.3 - 2026-07-06

### Added

- *(runtime)* improve cancellation for multishot streams ([#962](https://github.com/compio-rs/compio/pull/962))

### Fixed

- *(runtime)* correct sched affinity mask on multi cores ([#956](https://github.com/compio-rs/compio/pull/956))

## 0.12.2 - 2026-06-15

### Fixed

- *(runtime)* features of `futures-util` ([#951](https://github.com/compio-rs/compio/pull/951))

## 0.12.1 - 2026-06-14

### Added

- *(runtime)* poll-based API for PollFd ([#944](https://github.com/compio-rs/compio/pull/944))

### Other

- release ([#940](https://github.com/compio-rs/compio/pull/940))

## 0.12.0 - 2026-05-27

### Added

- *(runtime)* [**breaking**] auto loop multishot ([#934](https://github.com/compio-rs/compio/pull/934))

### Changed

- replace `cfg_if` with `cfg_select` ([#925](https://github.com/compio-rs/compio/pull/925))
- use FutureExt if possible ([#923](https://github.com/compio-rs/compio/pull/923))

### Fixed

- *(runtime)* split the runtime to avoid ref cycle ([#911](https://github.com/compio-rs/compio/pull/911))

## 0.12.0-rc.2 - 2026-05-15

### Added

- *(driver)* method to flush the operations ([#919](https://github.com/compio-rs/compio/pull/919))
- *(driver,executor,runtime)* [**breaking**] remove notify-always ([#902](https://github.com/compio-rs/compio/pull/902))

### Fixed

- *(executor)* avoid abort on drop ([#901](https://github.com/compio-rs/compio/pull/901))

### Other

- *(runtime)* check that runtime does not abort ([#914](https://github.com/compio-rs/compio/pull/914))

## 0.12.0-rc.1 - 2026-04-20

### Added

- *(net)* multi & managed for recvfrom & recvmsg ([#838](https://github.com/compio-rs/compio/pull/838))
- *(runtime,fs,net)* high-level multishot ([#830](https://github.com/compio-rs/compio/pull/830))
- *(runtime)* [**breaking**] waker-based future combinator ([#825](https://github.com/compio-rs/compio/pull/825))
- [**breaking**] compio-executor ([#790](https://github.com/compio-rs/compio/pull/790))
- *(runtime)* use published send-wrapper ([#778](https://github.com/compio-rs/compio/pull/778))
- *(runtime)* `submit_multi` ([#743](https://github.com/compio-rs/compio/pull/743))
- *(driver)* make stub & iocp driver non-send and test ([#728](https://github.com/compio-rs/compio/pull/728))
- *(driver)* make Runtime::submit public ([#722](https://github.com/compio-rs/compio/pull/722))
- *(driver)* add register_files/unregister_files for io_uring fixed-file ops ([#718](https://github.com/compio-rs/compio/pull/718))
- *(runtime)* [**breaking**] remove event ([#707](https://github.com/compio-rs/compio/pull/707))
- *(runtime)* cancel & future combinator ([#665](https://github.com/compio-rs/compio/pull/665))

### Changed

- *(driver)* require Default for Control ([#859](https://github.com/compio-rs/compio/pull/859))
- *(executor)* [**breaking**] v3 ([#840](https://github.com/compio-rs/compio/pull/840))
- [**breaking**] rename all "canceled" to "cancelled" ([#826](https://github.com/compio-rs/compio/pull/826))
- [**breaking**] buffer pool & managed IO ([#820](https://github.com/compio-rs/compio/pull/820))
- *(driver)* get rid of pin ([#758](https://github.com/compio-rs/compio/pull/758))
- *(driver)* [**breaking**] make update_waker take &Key ([#742](https://github.com/compio-rs/compio/pull/742))
- *(runtime)* make `poll_task_with_extra` consistent ([#736](https://github.com/compio-rs/compio/pull/736))
- [**breaking**] move {Async,Poll}Fd to runtime ([#662](https://github.com/compio-rs/compio/pull/662))

### Fixed

- *(runtime)* report correct error in stream ([#880](https://github.com/compio-rs/compio/pull/880))
- *(runtime)* remove generic for ext waker ([#839](https://github.com/compio-rs/compio/pull/839))
- *(runtime)* cleanup dependencies ([#793](https://github.com/compio-rs/compio/pull/793))
- unused_features ([#739](https://github.com/compio-rs/compio/pull/739))
- *(runtime)* cfg-if not available without event ([#706](https://github.com/compio-rs/compio/pull/706))

### Other

- remove "authors" field in metadata ([#711](https://github.com/compio-rs/compio/pull/711))
- fix deprecation note ([#666](https://github.com/compio-rs/compio/pull/666))

## [0.11.0](https://github.com/compio-rs/compio/compare/v0.17.0...v0.18.0) - 2026-01-28

### Added

- *(runtime)* future combinator ([#639](https://github.com/compio-rs/compio/pull/639))
- *(runtime)* make `submit` return named future ([#615](https://github.com/compio-rs/compio/pull/615))
- *(runtime)* expose future type for submit ([#614](https://github.com/compio-rs/compio/pull/614))
- [**breaking**] fs & net feature ([#564](https://github.com/compio-rs/compio/pull/564))

### Changed

- *(runtime)* [**breaking**] submit future ([#632](https://github.com/compio-rs/compio/pull/632))
- *(driver)* extra ([#624](https://github.com/compio-rs/compio/pull/624))
- *(driver)* use `thin-cell` for `Key` ([#620](https://github.com/compio-rs/compio/pull/620))
- *(driver,runtime)* merge overlapped and flags into unified `Extra` ([#559](https://github.com/compio-rs/compio/pull/559))

### Fixed

- *(runtime)* delete op.rs ([#633](https://github.com/compio-rs/compio/pull/633))

### Other

- deploy docs ([#641](https://github.com/compio-rs/compio/pull/641))
- deny `rustdoc::broken_intra_doc_links` ([#574](https://github.com/compio-rs/compio/pull/574))
- fix broken builds ([#562](https://github.com/compio-rs/compio/pull/562))

# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.13.0-beta.3](https://github.com/compio-rs/compio/compare/compio-driver-v0.13.0-beta.2...compio-driver-v0.13.0-beta.3) - 2027-01-02

### Added

- *(runtime)* [**breaking**] fixed buffer ([#1250](https://github.com/compio-rs/compio/pull/1250))
- *(driver)* detect ioprio ([#1039](https://github.com/compio-rs/compio/pull/1039))
- *(driver)* add proactor-owned fixed buffer pools and fixed I/O ([#1237](https://github.com/compio-rs/compio/pull/1237))
- *(driver,iour)* expose IORING_CQE_F_BUF_MORE through Extra ([#1142](https://github.com/compio-rs/compio/pull/1142))
- *(driver/iour)* expose the remaining io-uring setup flags ([#1198](https://github.com/compio-rs/compio/pull/1198))
- *(driver)* unbounded asyncify
- *(ws,quic,tls)* [**breaking**] remove deprecated ring ([#1185](https://github.com/compio-rs/compio/pull/1185))

### Changed

- [**breaking**] blocking pool ([#1201](https://github.com/compio-rs/compio/pull/1201))

### Fixed

- *(driver/iour)* mark the driver awake when a poll times out ([#1261](https://github.com/compio-rs/compio/pull/1261))
- *(driver)* hand SharedFd off from its last holder ([#1258](https://github.com/compio-rs/compio/pull/1258))
- *(driver)* fix buffer pool bounds, set_capacity truncation, and ring aliasing ([#1245](https://github.com/compio-rs/compio/pull/1245))
- *(driver)* reject a foreign Extra before queueing the io_uring SQE ([#1136](https://github.com/compio-rs/compio/pull/1136))
- *(driver)* reject an Extra created for another driver type ([#1235](https://github.com/compio-rs/compio/pull/1235))
- *(driver)* make the buffer ring tail a real atomic ([#1134](https://github.com/compio-rs/compio/pull/1134))
- *(driver)* forward polling completions in fused operations ([#1202](https://github.com/compio-rs/compio/pull/1202))
- *(driver)* free buffer pool allocations when BufControl::new fails ([#1200](https://github.com/compio-rs/compio/pull/1200))
- *(runtime)* prune expired cancellation registrations ([#1193](https://github.com/compio-rs/compio/pull/1193))
- *(driver/iour)* run deferred completions during notified polls ([#1196](https://github.com/compio-rs/compio/pull/1196))

### Other

- *(driver/iour)* skip empty enters when nothing is submitted or awaited ([#1262](https://github.com/compio-rs/compio/pull/1262))
- *(driver,poll)* keep fd registrations across waits ([#1271](https://github.com/compio-rs/compio/pull/1271))
- *(deps)* update smallvec requirement from 1.13.2 to 2.0.0 ([#1274](https://github.com/compio-rs/compio/pull/1274))
- *(driver)* cap IOCP batches at 16 ([#1215](https://github.com/compio-rs/compio/pull/1215))
- *(driver,polling)* remove unnecessary allocation during poll ([#1209](https://github.com/compio-rs/compio/pull/1209))
- *(driver/iour)* avoid redundant key borrows on submission and completion ([#1208](https://github.com/compio-rs/compio/pull/1208))
- *(driver,iour)* build and push SQEs inside the monomorphized carrier ([#1156](https://github.com/compio-rs/compio/pull/1156))
- *(driver/iour)* skip empty enters on notified polls ([#1197](https://github.com/compio-rs/compio/pull/1197))
- *(deps)* update windows-sys requirement from 0.61.0 to 0.101.0 ([#1173](https://github.com/compio-rs/compio/pull/1173))

## 0.13.0-beta.2 - 2026-11-29

### Added

- *(driver,iour)* expose the second half of 32-byte CQEs ([#1140](https://github.com/compio-rs/compio/pull/1140))

### Changed

- *(driver,net)* [**breaking**] socket state ([#1133](https://github.com/compio-rs/compio/pull/1133))

### Fixed

- *(driver,iocp)* report Winsock error codes for socket operations ([#1146](https://github.com/compio-rs/compio/pull/1146))
- *(driver,iour,iocp)* drop ops that have been cancelled ([#1104](https://github.com/compio-rs/compio/pull/1104))
- *(driver, iour)* avoid double-owning fds on blocking fallback ([#1127](https://github.com/compio-rs/compio/pull/1127))
- *(buf)* mark maybe-uninit return unsafe ([#1128](https://github.com/compio-rs/compio/pull/1128))
- *(driver, polling)* stall in kqueue polling driver ([#1121](https://github.com/compio-rs/compio/pull/1121))
- *(driver,iocp)* translate ERROR_NETNAME_DELETED to WSAECONNRESET ([#1092](https://github.com/compio-rs/compio/pull/1092))
- *(driver)* poll IOCP after wake-up ([#1093](https://github.com/compio-rs/compio/pull/1093))
- *(driver, iour)* Bump io-uring dependency to 0.7.15 ([#1101](https://github.com/compio-rs/compio/pull/1101))
- *(driver)* readv buffers into their spare capacity ([#1097](https://github.com/compio-rs/compio/pull/1097))
- *(driver,iour)* use the file position for non-positional IO ([#1096](https://github.com/compio-rs/compio/pull/1096))

### Other

- *(driver)* collect single-slice msghdr iovecs inline ([#1123](https://github.com/compio-rs/compio/pull/1123))
- *(deps)* bump rust-toolchain ([#1117](https://github.com/compio-rs/compio/pull/1117))
- *(deps)* bump rust-toolchain ([#1098](https://github.com/compio-rs/compio/pull/1098))

## 0.13.0-beta.1 - 2026-09-27

### Added

- *(driver,fs)* add async xattr reads  ([#1041](https://github.com/compio-rs/compio/pull/1041))
- *(runtime,tls,ws)* [**breaking**] use PollFd in TLS ([#1012](https://github.com/compio-rs/compio/pull/1012))
- *(buf)* make `IoBuf`, `SetLen`, and `IoBufMut` dyn-compatible ([#969](https://github.com/compio-rs/compio/pull/969))

### Changed

- cleanup dependencies ([#1066](https://github.com/compio-rs/compio/pull/1066))

### Fixed

- *(driver/iour)* wake after draining a full SQ ([#1036](https://github.com/compio-rs/compio/pull/1036))
- *(driver,iour)* remove the CQE drain that freed multishot keys twice ([#1025](https://github.com/compio-rs/compio/pull/1025))
- *(style)* apply new nightly clippy::needless-nonzero-get ([#1022](https://github.com/compio-rs/compio/pull/1022))
- semicolon_in_expressions_from_macros ([#977](https://github.com/compio-rs/compio/pull/977))
- *(compio-fs)* populate ctime correctly ([#968](https://github.com/compio-rs/compio/pull/968))

### Other

- *(driver/iour)* track in_flight ops in a SlotMap keyed from op extra ([#1019](https://github.com/compio-rs/compio/pull/1019))
- *(fmt)* apply new nightly rustfmt ([#1023](https://github.com/compio-rs/compio/pull/1023))
- *(driver)* assert what a dropped Proactor does with in-flight ops ([#1018](https://github.com/compio-rs/compio/pull/1018))
- format the cfg_select! bodies ([#990](https://github.com/compio-rs/compio/pull/990))
- *(driver,iour)* rewrap a doc comment past the comment width ([#986](https://github.com/compio-rs/compio/pull/986))
- bump cfg_aliases ([#980](https://github.com/compio-rs/compio/pull/980))

## 0.12.4 - 2026-07-06

### Fixed

- *(driver,iour)* set IORING_ENTER_NO_IOWAIT on CQE wait ([#957](https://github.com/compio-rs/compio/pull/957))
- *(driver)* unify buffer pool error to ResourceBusy across backends ([#961](https://github.com/compio-rs/compio/pull/961))

## 0.12.3 - 2026-06-14

### Fixed

- drop linux_5_11 requirement ([#947](https://github.com/compio-rs/compio/pull/947))

## 0.12.2 - 2026-06-05

### Fixed

- close ring instance before dropping in_flight data ([#943](https://github.com/compio-rs/compio/pull/943))

## 0.12.1 - 2026-06-01

### Fixed

- *(driver,iour)* set correct poll_first flag ([#939](https://github.com/compio-rs/compio/pull/939))

## 0.12.0 - 2026-05-27

### Added

- *(driver,net)* [**breaking**] more nonempty ([#906](https://github.com/compio-rs/compio/pull/906))
- *(log)* reduce unused warnings ([#924](https://github.com/compio-rs/compio/pull/924))

### Changed

- replace `cfg_if` with `cfg_select` ([#925](https://github.com/compio-rs/compio/pull/925))

### Fixed

- *(driver)* bounds-check buffer_id in Shared::reset ([#927](https://github.com/compio-rs/compio/pull/927))

### Other

- check android & ios ([#922](https://github.com/compio-rs/compio/pull/922))

## 0.12.0-rc.2 - 2026-05-15

### Added

- *(compat)* runtime compatibility layers ([#920](https://github.com/compio-rs/compio/pull/920))
- *(driver)* method to flush the operations ([#919](https://github.com/compio-rs/compio/pull/919))
- *(driver,executor,runtime)* [**breaking**] remove notify-always ([#902](https://github.com/compio-rs/compio/pull/902))
- *(driver)* add support for single issuer and deferred task run in ProactorBuilder ([#908](https://github.com/compio-rs/compio/pull/908))
- *(driver, net)* support recv_send_poll_first ([#894](https://github.com/compio-rs/compio/pull/894))
- *(driver,iour)* detect kernel version & fallback ([#903](https://github.com/compio-rs/compio/pull/903))
- *(driver,net)* [**breaking**] reuse socket on Windows ([#887](https://github.com/compio-rs/compio/pull/887))
- *(driver)* add `sqpoll_cpu` in ProactorBuilder ([#900](https://github.com/compio-rs/compio/pull/900))
- *(io,net)* async zerocopy write traits ([#898](https://github.com/compio-rs/compio/pull/898))

### Fixed

- *(driver)* compile on android ([#916](https://github.com/compio-rs/compio/pull/916))

### Other

- add more targets for docs.rs ([#896](https://github.com/compio-rs/compio/pull/896))

## 0.12.0-rc.1 - 2026-04-20

### Added

- *(driver)* add more flags to Extra ([#858](https://github.com/compio-rs/compio/pull/858))
- *(driver)* add Extra::needs_polling ([#857](https://github.com/compio-rs/compio/pull/857))
- *(driver)* recvmsg multi ([#842](https://github.com/compio-rs/compio/pull/842))
- *(driver)* buffer pool allocator ([#854](https://github.com/compio-rs/compio/pull/854))
- *(driver,iour)* allow to specify cqsize ([#834](https://github.com/compio-rs/compio/pull/834))
- *(runtime)* [**breaking**] waker-based future combinator ([#825](https://github.com/compio-rs/compio/pull/825))
- *(driver)* yield_now in push_blocking loop ([#816](https://github.com/compio-rs/compio/pull/816))
- *(driver,fs,unix)* async anonymous pipe ([#807](https://github.com/compio-rs/compio/pull/807))
- *(driver,net,unix)* async bind & listen ([#806](https://github.com/compio-rs/compio/pull/806))
- *(io)* add traits for reading/writing with ancillary data ([#717](https://github.com/compio-rs/compio/pull/717))
- implement IntoInner for PollOnce and Splice ([#792](https://github.com/compio-rs/compio/pull/792))
- *(net,win)* make `socket` & `shutdown` sync ([#789](https://github.com/compio-rs/compio/pull/789))
- *(driver)* [**breaking**] accept multi ([#747](https://github.com/compio-rs/compio/pull/747))
- *(driver)* fallback for zerocopy ops ([#755](https://github.com/compio-rs/compio/pull/755))
- *(driver)* send zerocopy for Linux ([#754](https://github.com/compio-rs/compio/pull/754))
- update thin-cell ([#738](https://github.com/compio-rs/compio/pull/738))
- *(driver)* multishot op ([#715](https://github.com/compio-rs/compio/pull/715))
- *(driver)* make stub & iocp driver non-send and test ([#728](https://github.com/compio-rs/compio/pull/728))
- *(driver)* add register_files/unregister_files for io_uring fixed-file ops ([#718](https://github.com/compio-rs/compio/pull/718))
- *(driver)* entry fallback ([#716](https://github.com/compio-rs/compio/pull/716))
- *(driver)* add recv_from_managed operation support ([#709](https://github.com/compio-rs/compio/pull/709))
- *(fs)* dirfd support ([#703](https://github.com/compio-rs/compio/pull/703))
- *(driver,unix)* [**breaking**] support dirfd relative fs ops ([#699](https://github.com/compio-rs/compio/pull/699))
- *(driver,iocp)* impl AsFd for borrowed handle ([#694](https://github.com/compio-rs/compio/pull/694))
- *(driver)* force OpCode support ([#690](https://github.com/compio-rs/compio/pull/690))
- *(dispatcher)* block standard POSIX signals on worker threads ([#672](https://github.com/compio-rs/compio/pull/672))
- *(runtime)* cancel & future combinator ([#665](https://github.com/compio-rs/compio/pull/665))
- *(driver)* cancel token ([#660](https://github.com/compio-rs/compio/pull/660))

### Changed

- [**breaking**] use rustix ([#876](https://github.com/compio-rs/compio/pull/876))
- *(driver)* adjust sys layout ([#870](https://github.com/compio-rs/compio/pull/870))
- *(driver)* use WeakKey for Cancel ([#864](https://github.com/compio-rs/compio/pull/864))
- *(driver)* handle panicking ([#853](https://github.com/compio-rs/compio/pull/853))
- *(driver)* require Default for Control ([#859](https://github.com/compio-rs/compio/pull/859))
- [**breaking**] buffer pool & managed IO ([#820](https://github.com/compio-rs/compio/pull/820))
- *(driver,unix)* use control api ([#804](https://github.com/compio-rs/compio/pull/804))
- *(driver,iocp)* use control api ([#803](https://github.com/compio-rs/compio/pull/803))
- *(driver)* get rid of pin ([#758](https://github.com/compio-rs/compio/pull/758))
- *(net)* adjust `send*` methods ([#770](https://github.com/compio-rs/compio/pull/770))
- *(driver)* record multishot results in ops ([#748](https://github.com/compio-rs/compio/pull/748))
- *(driver)* [**breaking**] make update_waker take &Key ([#742](https://github.com/compio-rs/compio/pull/742))
- *(driver)* shared fd ([#661](https://github.com/compio-rs/compio/pull/661))

### Fixed

- *(driver,iour)* len field for RecvMulti ([#879](https://github.com/compio-rs/compio/pull/879))
- *(driver)* test cancel for windows ([#881](https://github.com/compio-rs/compio/pull/881))
- *(driver,unix)* add some control API usages ([#832](https://github.com/compio-rs/compio/pull/832))
- *(driver)* avoid leak if not consumed ([#809](https://github.com/compio-rs/compio/pull/809))
- *(driver,fs)* add Sync on fds of AsyncifyFd* ([#805](https://github.com/compio-rs/compio/pull/805))
- *(driver)* memory leaks on drop ([#769](https://github.com/compio-rs/compio/pull/769))
- *(driver)* rust-analyzer is confused by Extra ([#740](https://github.com/compio-rs/compio/pull/740))
- unused_features ([#739](https://github.com/compio-rs/compio/pull/739))
- *(driver,iour)* make `Driver` non-`Send` ([#727](https://github.com/compio-rs/compio/pull/727))
- *(driver,net)* [**breaking**] to/from/msg have optional address ([#721](https://github.com/compio-rs/compio/pull/721))
- *(driver,stub)* allow creation ([#705](https://github.com/compio-rs/compio/pull/705))
- *(driver,unix)* `set_result` for `OpenFile` & `CreateSocket` ([#701](https://github.com/compio-rs/compio/pull/701))
- *(driver)* key is not unique when spawn_blocking ([#675](https://github.com/compio-rs/compio/pull/675))
- *(driver)* statx on musl ([#669](https://github.com/compio-rs/compio/pull/669))
- *(driver)* the fusion driver with polling variant ([#670](https://github.com/compio-rs/compio/pull/670))

### Other

- *(driver)* release buffer pool ([#810](https://github.com/compio-rs/compio/pull/810))
- *(driver)* read multi on pipe ([#760](https://github.com/compio-rs/compio/pull/760))
- remove "authors" field in metadata ([#711](https://github.com/compio-rs/compio/pull/711))
- *(driver)* fix doc for Dispatchable ([#693](https://github.com/compio-rs/compio/pull/693))

## [0.11.1](https://github.com/compio-rs/compio/compare/v0.17.0...v0.18.0) - 2026-01-28

### Added

- *(driver)* [**breaking**] full iour fallback ([#656](https://github.com/compio-rs/compio/pull/656))
- *(runtime)* future combinator ([#639](https://github.com/compio-rs/compio/pull/639))
- *(fs)* splice ([#635](https://github.com/compio-rs/compio/pull/635))
- *(driver)* fake splice test ([#638](https://github.com/compio-rs/compio/pull/638))
- *(driver,iour)* support personality ([#630](https://github.com/compio-rs/compio/pull/630))
- *(driver,quic)* use synchrony ([#628](https://github.com/compio-rs/compio/pull/628))
- *(driver)* use nix instead of rustix ([#627](https://github.com/compio-rs/compio/pull/627))
- *(driver,poll)* multi fd ([#623](https://github.com/compio-rs/compio/pull/623))
- *(driver)* ensure that all supported statx fields are filled ([#625](https://github.com/compio-rs/compio/pull/625))
- *(driver)* add splice ([#609](https://github.com/compio-rs/compio/pull/609))
- *(driver, fs)* truncate file ([#611](https://github.com/compio-rs/compio/pull/611))
- *(driver,unix)* use stat64 if possible ([#597](https://github.com/compio-rs/compio/pull/597))
- [**breaking**] fs & net feature ([#564](https://github.com/compio-rs/compio/pull/564))
- *(driver)* distinguish Read/Write & Recv/Send ([#567](https://github.com/compio-rs/compio/pull/567))
- *(driver)* stablize aliases of OpCode ([#566](https://github.com/compio-rs/compio/pull/566))

### Changed

- *(driver)* [**breaking**] make opcode unsafe ([#650](https://github.com/compio-rs/compio/pull/650))
- *(runtime)* [**breaking**] submit future ([#632](https://github.com/compio-rs/compio/pull/632))
- *(driver)* extra ([#624](https://github.com/compio-rs/compio/pull/624))
- *(driver,poll)* with_events ([#622](https://github.com/compio-rs/compio/pull/622))
- *(driver)* use `thin-cell` for `Key` ([#620](https://github.com/compio-rs/compio/pull/620))
- *(driver)* limit usage of Key::new_unchecked ([#618](https://github.com/compio-rs/compio/pull/618))
- *(driver)* make Key less unsafe ([#616](https://github.com/compio-rs/compio/pull/616))
- *(buf)* rename as_slice to as_init ([#594](https://github.com/compio-rs/compio/pull/594))
- set_buf_init ([#579](https://github.com/compio-rs/compio/pull/579))
- *(driver,iocp)* [**breaking**] make `OpCode::cancel` safe ([#575](https://github.com/compio-rs/compio/pull/575))
- *(driver)* use pin_project_lite for Ops ([#570](https://github.com/compio-rs/compio/pull/570))
- *(driver,runtime)* merge overlapped and flags into unified `Extra` ([#559](https://github.com/compio-rs/compio/pull/559))
- *(buf)* better IoBuf ([#555](https://github.com/compio-rs/compio/pull/555))

### Fixed

- *(driver,iour)* cancel leaks the key ([#652](https://github.com/compio-rs/compio/pull/652))
- *(driver)* user_data does not exist ([#643](https://github.com/compio-rs/compio/pull/643))
- *(driver)* multi fd ([#636](https://github.com/compio-rs/compio/pull/636))
- *(driver, IOCP)* cap buf, sys_slice length to u32 ([#613](https://github.com/compio-rs/compio/pull/613))
- *(driver,stub)* compile ([#612](https://github.com/compio-rs/compio/pull/612))
- *(iour)* cap buf len to u32::MAX ([#600](https://github.com/compio-rs/compio/pull/600)) ([#601](https://github.com/compio-rs/compio/pull/601))
- *(buf,driver)* safety around `set_len` ([#585](https://github.com/compio-rs/compio/pull/585))
- *(driver,iocp)* send* & recv* might receive dangling ptrs ([#572](https://github.com/compio-rs/compio/pull/572))
- *(driver)* stub driver is broken ([#560](https://github.com/compio-rs/compio/pull/560))

### Other

- deploy docs ([#641](https://github.com/compio-rs/compio/pull/641))
- *(driver)* update `SockAddrStorage` usage ([#599](https://github.com/compio-rs/compio/pull/599))
- deny `rustdoc::broken_intra_doc_links` ([#574](https://github.com/compio-rs/compio/pull/574))
- fix broken builds ([#562](https://github.com/compio-rs/compio/pull/562))

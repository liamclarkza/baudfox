# Third-party code

## btleplug 0.13.6

A copy of the published crate, used through `[patch.crates-io]` in the workspace's `Cargo.toml`. A Bluetooth UART is
a byte stream, and the published version can lose or delay parts of one. What differs:

- `src/api/notification_queues.rs`, used by `src/corebluetooth/peripheral.rs` and `src/winrtble/peripheral.rs`:
  notifications go through a queue without a limit for each subscriber. The published crate uses a broadcast channel
  that holds 16 and silently drops the oldest when more arrive at once.
- `src/corebluetooth/internal.rs`: while writes without response are queued, macOS is asked every 250 ms whether they
  can be sent. The published crate waits for `peripheralIsReadyToSendWriteWithoutResponse:` alone, which does not
  always come.
- `src/winrtble/ble/characteristic.rs`: a failed write on Windows also gives the device's ATT error code.
- Left out: the examples, the Android Java sources, the change log, and `src/common/util.rs`, which is no longer used.

`NotificationQueues` is public and `baudfox-core` uses it in its tests, so the tests do not compile against a version
without the first change.

Its own tests run with

    cargo test --lib --manifest-path third_party/btleplug/Cargo.toml --target-dir target/btleplug

Do not add `--ignored`: those tests use the real Bluetooth adapter, and macOS asks the user for permission.

To update: replace the copy with the new version, make the changes above again unless they were accepted upstream, and
change the version in both `Cargo.toml` files.

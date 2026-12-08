//! Test fixtures only: two throwaway Tray updater key pairs, made for these
//! tests with `tauri signer generate` (CLI 2.12.6) and a signature made with
//! `tauri signer sign`. Their secret halves were thrown away; they are not
//! and never were release keys (those are under `keys/release/`).

// Each test target that includes this file uses only some of it.
#![allow(dead_code)]

/// The `.pub` file of throwaway key A (key id F1DA770C6F11013D).
pub const KEY_A_PUB: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEYxREE3NzBDNkYxMTAxM0QKUldROUFSRnZESGZhOGQ4L2ROeG1DU3dMMDVCMEg1SE5TR0MxL1ZYVjB4M3ZFbUEvUGsydmFSWEUK";

/// The `.pub` file of throwaway key B (key id 8CB4F5A962AE5B61).
pub const KEY_B_PUB: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDhDQjRGNUE5NjJBRTVCNjEKUldSaFc2NWlxZlcwakl0T3RIWHRPVjgzTDJBYXNIWW52NWRqL2ZvVnZiUE40ZWY2SjI2Q1RLT0UK";

/// The signed file: a stand-in for an installer.
pub const PAYLOAD: &[u8] = b"A stand-in for a TinyThing installer.\n";

/// `PAYLOAD`'s `.sig` file, signed with key A for app version 0.1.0
/// (`signer sign --app-version 0.1.0`, as `tauri build` signs).
pub const PAYLOAD_SIG_A_0_1_0: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVROUFSRnZESGZhOGYreFU5WGttYnBrL1IvRGlWOHRDbU1MZk9uRXlPaWNlVUpRcEFuaXpFUko1WTA4ZVpiOUNKL3p0RWhJQUFERTlPLzFzNjk3OG1yL09zcU8yaytpd1FVPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk2NzUwOTk0CWZpbGU6cGF5bG9hZC5iaW4JdmVyc2lvbjowLjEuMAp4NnFDRDdPc2FFZThXVjBFVVRoZTlFMFFmdUw5bDhyMytzSk9rSit5L1V5bTk2NzhxeCtyazh1L0JNTjNUS2Jvd2MzZ1dDd0pZOGhkeHp6OXd6RHRDQT09Cg==";

/// `PAYLOAD`'s `.sig` file, signed with key A without an app version.
pub const PAYLOAD_SIG_A_UNVERSIONED: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVROUFSRnZESGZhOFZhTUxSblFMOHdSN3JaS0hKRDhvNEdJM1hzYzFJS0ptb25uc2g0TUpzNllXbllQVmh3MmQxU092MGJhWXZFY3FWUHZRWXNCVUQ3S3M5N21VQzFWcmdJPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk2NzUxMDE3CWZpbGU6cGF5bG9hZC5iaW4KNTk0R1ZrT2lWdW5wNnRtdHdpM25XanQ5WHZ4OHlaNHk2M0dsZHZ3SkpYTlhnZ3VmYndUaERrcmxpRzRDZjlOTDNHNENzYWdFdnJjOTJzb3ZOSXhQQVE9PQo=";

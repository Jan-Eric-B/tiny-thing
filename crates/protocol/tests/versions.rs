//! Versions as other crates use them: a package's manifest is typed with
//! them, and the packer reads a software version from its command line.

// Test code fails loudly on purpose.
#![allow(clippy::unwrap_used)]

use protocol::SoftwareVersion;
use protocol::local::{LOCAL_PROTOCOL_VERSION, LocalProtocolVersion};

#[test]
fn a_software_version_reads_from_its_text() {
    assert_eq!(
        "0.3.1".parse::<SoftwareVersion>().unwrap(),
        SoftwareVersion::new(0, 3, 1)
    );
    assert_eq!(
        "1.200.70000".parse::<SoftwareVersion>().unwrap(),
        SoftwareVersion::new(1, 200, 70_000)
    );
    let version = SoftwareVersion::new(4, 0, 12);
    assert_eq!(
        version.to_string().parse::<SoftwareVersion>().unwrap(),
        version
    );
}

#[test]
fn anything_but_three_decimal_parts_is_not_a_software_version() {
    for text in [
        "",
        "1",
        "1.2",
        "1.2.3.4",
        "1..3",
        "a.b.c",
        "1.2.3-rc.1",
        "1.2.3+build",
        "+1.2.3",
        " 1.2.3",
        "1.2.4294967296",
    ] {
        assert!(text.parse::<SoftwareVersion>().is_err(), "{text:?}");
    }
}

#[test]
fn the_local_protocol_version_is_a_number_of_its_own() {
    assert_eq!(LOCAL_PROTOCOL_VERSION, LocalProtocolVersion(1));
    assert_eq!(LocalProtocolVersion(4).to_string(), "4");
    // A varint, like every protocol number.
    assert_eq!(
        postcard::to_allocvec(&LocalProtocolVersion(300)).unwrap(),
        [0xAC, 0x02]
    );
}

//! Whether the Device is on a link of this computer, from the computer's own
//! IP addresses. Pure, so the rule is tested without Windows.

use std::net::IpAddr;
use tray_core::link::Link;

/// An IP address of this computer, with the length of the prefix that is
/// on its link (its subnet).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalAddress {
    pub ip: IpAddr,
    pub prefix_len: u8,
}

/// [`Link::Present`] when one of `addresses` is in the same subnet as
/// `device`: the computer has a network interface on the Device's USB
/// network, so the Device is reachable without a router.
pub fn link_to(device: IpAddr, addresses: &[LocalAddress]) -> Link {
    if addresses.iter().any(|ours| same_subnet(*ours, device)) {
        Link::Present
    } else {
        Link::Absent
    }
}

/// Whether `other` is in the subnet of `ours`: the same family, and the same
/// first `prefix_len` bits. A prefix of zero (every address) or longer than
/// the address is no subnet.
fn same_subnet(ours: LocalAddress, other: IpAddr) -> bool {
    let prefix_len = u32::from(ours.prefix_len);
    let (ours, other, bits) = match (ours.ip, other) {
        (IpAddr::V4(ours), IpAddr::V4(other)) => {
            (u128::from(ours.to_bits()), u128::from(other.to_bits()), 32)
        }
        (IpAddr::V6(ours), IpAddr::V6(other)) => (ours.to_bits(), other.to_bits(), 128),
        _ => return false,
    };
    if prefix_len == 0 || prefix_len > bits {
        return false;
    }
    let host_bits = bits - prefix_len;
    (ours >> host_bits) == (other >> host_bits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    const DEVICE: IpAddr = IpAddr::V4(Ipv4Addr::new(172, 16, 42, 2));

    fn v4(a: u8, b: u8, c: u8, d: u8, prefix_len: u8) -> LocalAddress {
        LocalAddress {
            ip: IpAddr::V4(Ipv4Addr::new(a, b, c, d)),
            prefix_len,
        }
    }

    #[test]
    fn an_address_in_the_devices_subnet_is_a_link() {
        let addresses = [v4(192, 168, 1, 20, 24), v4(172, 16, 42, 1, 24)];

        assert_eq!(link_to(DEVICE, &addresses), Link::Present);
    }

    #[test]
    fn addresses_only_in_other_subnets_are_no_link() {
        let addresses = [v4(192, 168, 1, 20, 24), v4(172, 16, 43, 1, 24)];

        assert_eq!(link_to(DEVICE, &addresses), Link::Absent);
    }

    #[test]
    fn no_addresses_at_all_are_no_link() {
        assert_eq!(link_to(DEVICE, &[]), Link::Absent);
    }

    #[test]
    fn the_prefix_length_decides_where_the_subnet_ends() {
        // 172.16.42.0/30 holds .0 to .3.
        assert_eq!(link_to(DEVICE, &[v4(172, 16, 42, 1, 30)]), Link::Present);
        assert_eq!(
            link_to(
                IpAddr::V4(Ipv4Addr::new(172, 16, 42, 5)),
                &[v4(172, 16, 42, 1, 30)]
            ),
            Link::Absent
        );
    }

    #[test]
    fn the_pinned_device_is_linked_with_any_computer_address_in_its_slash_29() {
        // TinyThing OS pins the Device to 10.42.1.2/29; the computer gets .3
        // to .6 from the Device's DHCP.
        let device = IpAddr::V4(Ipv4Addr::new(10, 42, 1, 2));

        for host in 3..=6 {
            assert_eq!(
                link_to(device, &[v4(10, 42, 1, host, 29)]),
                Link::Present,
                "10.42.1.{host}/29"
            );
        }
    }

    #[test]
    fn the_pinned_devices_slash_29_is_no_link_for_the_next_one() {
        let device = IpAddr::V4(Ipv4Addr::new(10, 42, 1, 2));

        assert_eq!(link_to(device, &[v4(10, 42, 1, 10, 29)]), Link::Absent);
    }

    #[test]
    fn a_device_with_an_address_from_its_serial_is_linked_in_its_own_slash_29() {
        // A Device flashed before the address was pinned: 10.42.1.58/29,
        // the computer's address in the same /29 (10.42.1.56 to .63).
        let device = IpAddr::V4(Ipv4Addr::new(10, 42, 1, 58));

        assert_eq!(link_to(device, &[v4(10, 42, 1, 59, 29)]), Link::Present);
        assert_eq!(link_to(device, &[v4(10, 42, 1, 3, 29)]), Link::Absent);
    }

    #[test]
    fn a_prefix_of_zero_is_no_subnet() {
        // It would hold every address; no link announces itself that way.
        assert_eq!(link_to(DEVICE, &[v4(10, 0, 0, 1, 0)]), Link::Absent);
    }

    #[test]
    fn a_prefix_longer_than_the_address_is_no_subnet() {
        assert_eq!(link_to(DEVICE, &[v4(172, 16, 42, 2, 33)]), Link::Absent);
    }

    #[test]
    fn ipv6_subnets_count_too() {
        let device = IpAddr::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 2));
        let ours = LocalAddress {
            ip: IpAddr::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0x1234, 0, 0, 1)),
            prefix_len: 64,
        };

        assert_eq!(link_to(device, &[ours]), Link::Present);
    }

    #[test]
    fn an_address_of_the_other_family_is_no_link() {
        let ours = LocalAddress {
            ip: IpAddr::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1)),
            prefix_len: 64,
        };

        assert_eq!(link_to(DEVICE, &[ours]), Link::Absent);
    }
}

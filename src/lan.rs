//! Picks the LAN address that goes into the QR code.

use std::net::{IpAddr, Ipv4Addr, UdpSocket};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanAddress {
    pub address: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanInfo {
    pub address: String,
    pub addresses: Vec<LanAddress>,
    pub manual: bool,
}

const VIRTUAL: &[&str] = &[
    "vethernet",
    "wsl",
    "hyper-v",
    "docker",
    "vmware",
    "virtualbox",
    "loopback",
];

pub fn list() -> Vec<LanAddress> {
    let mut out: Vec<LanAddress> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.ip() {
            IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_link_local() => Some(LanAddress {
                address: v4.to_string(),
                name: i.name,
            }),
            _ => None,
        })
        .collect();
    out.dedup();
    out
}

/// The source address the OS would use to reach the internet. No packet is sent.
fn routed() -> Option<String> {
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    s.connect((Ipv4Addr::new(1, 1, 1, 1), 53)).ok()?;
    match s.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_unspecified() => Some(ip.to_string()),
        _ => None,
    }
}

pub fn select(addresses: &[LanAddress], routed: Option<&str>, manual: Option<&str>) -> String {
    let has = |a: &str| addresses.iter().any(|x| x.address == a);
    if let Some(m) = manual.filter(|m| has(m)) {
        return m.to_owned();
    }
    if let Some(r) = routed.filter(|r| has(r)) {
        return r.to_owned();
    }
    addresses
        .iter()
        .find(|a| {
            let n = a.name.to_lowercase();
            !VIRTUAL.iter().any(|v| n.contains(v))
        })
        .or(addresses.first())
        .map(|a| a.address.clone())
        .unwrap_or_else(|| "127.0.0.1".into())
}

pub fn resolve(manual: Option<&str>) -> LanInfo {
    let addresses = list();
    let address = select(&addresses, routed().as_deref(), manual);
    let manual = manual.is_some_and(|m| m == address);
    LanInfo {
        address,
        addresses,
        manual,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn a(address: &str, name: &str) -> LanAddress {
        LanAddress {
            address: address.into(),
            name: name.into(),
        }
    }

    #[test]
    fn selection_order() {
        let list = vec![
            a("172.20.0.1", "vEthernet (WSL)"),
            a("192.168.1.20", "Wi-Fi"),
            a("10.0.0.5", "Ethernet"),
        ];
        assert_eq!(
            select(&list, Some("10.0.0.5"), Some("192.168.1.20")),
            "192.168.1.20"
        );
        assert_eq!(select(&list, Some("10.0.0.5"), None), "10.0.0.5");
        assert_eq!(
            select(&list, Some("8.8.8.8"), Some("1.2.3.4")),
            "192.168.1.20"
        );
        assert_eq!(select(&[], None, None), "127.0.0.1");
    }
}

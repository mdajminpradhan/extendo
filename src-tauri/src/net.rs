//! LAN address helpers.
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};

/// Adapters that only exist inside this computer (virtual machines, containers, WSL).
fn is_internal(name: &str) -> bool {
    let n = name.to_lowercase();
    ["vethernet", "virtualbox", "vmware", "vmnet", "docker", "wsl", "hyper-v", "bridge1", "virbr"].iter().any(|k| n.contains(k))
}

/// Our IPv4 addresses that other devices can use; the one that leads to the router comes first.
pub fn lan_ips() -> Vec<Ipv4Addr> {
    let main = match local_ip_for(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1))) {
        Some(IpAddr::V4(ip)) if !ip.is_loopback() && !ip.is_link_local() => Some(ip),
        _ => None,
    };
    let mut out: Vec<((bool, bool), Ipv4Addr)> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.ip() {
            // A few networks (universities) hand out public addresses; trust the main one.
            IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_link_local() && (v4.is_private() || Some(v4) == main) => {
                Some(((Some(v4) != main, i.name != "en0"), v4)).filter(|_| Some(v4) == main || !is_internal(&i.name))
            }
            _ => None,
        })
        .collect();
    out.sort();
    out.dedup();
    out.into_iter().map(|(_, ip)| ip).collect()
}

/// The local address the OS would use to reach `remote` (no packets are sent).
pub fn local_ip_for(remote: IpAddr) -> Option<IpAddr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect(SocketAddr::new(remote, 9)).ok()?;
    let ip = sock.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then_some(ip)
}

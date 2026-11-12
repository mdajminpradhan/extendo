//! LAN address helpers.
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};

/// Private IPv4 addresses of up, non-loopback interfaces; en0 (WiFi/Ethernet) first.
pub fn lan_ips() -> Vec<Ipv4Addr> {
    let mut out: Vec<(bool, Ipv4Addr)> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.ip() {
            IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_link_local() && v4.is_private() => {
                Some((i.name != "en0", v4))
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

use std::net::{IpAddr, SocketAddr};

use konnext_proto::identity::CertFingerprint;
use konnext_proto::message::PeerOs;
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use serde::{Deserialize, Serialize};
use tokio::net::UdpSocket;

use crate::error::NetError;

pub const MDNS_SERVICE_TYPE: &str = "_konnext._udp.local.";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveryAnnouncement {
    pub device_id: String,
    pub device_name: String,
    pub os: PeerOs,
    pub quic_port: u16,
    pub fingerprint: CertFingerprint,
}

pub struct DiscoverySocket {
    socket: UdpSocket,
}

impl DiscoverySocket {
    pub async fn bind(addr: SocketAddr) -> Result<Self, NetError> {
        let socket = UdpSocket::bind(addr).await?;
        let _ = socket.set_broadcast(true);
        Ok(Self { socket })
    }

    pub fn local_addr(&self) -> Result<SocketAddr, NetError> {
        Ok(self.socket.local_addr()?)
    }

    pub async fn send_to(
        &self,
        ann: &DiscoveryAnnouncement,
        target: SocketAddr,
    ) -> Result<(), NetError> {
        let bytes = postcard::to_allocvec(ann).map_err(konnext_proto::error::ProtoError::from)?;
        self.socket.send_to(&bytes, target).await?;
        Ok(())
    }

    pub async fn recv_from(&self) -> Result<(DiscoveryAnnouncement, SocketAddr), NetError> {
        let mut buf = [0u8; 2048];
        let (len, from) = self.socket.recv_from(&mut buf).await?;
        let ann =
            postcard::from_bytes(&buf[..len]).map_err(konnext_proto::error::ProtoError::from)?;
        Ok((ann, from))
    }
}

pub struct MdnsAdvertiser {
    daemon: ServiceDaemon,
    fullname: String,
}

impl MdnsAdvertiser {
    pub fn register(ann: &DiscoveryAnnouncement, ips: &[IpAddr]) -> Result<Self, NetError> {
        let daemon = ServiceDaemon::new().map_err(|e| NetError::Discovery(e.to_string()))?;
        let host = format!("{}.local.", ann.device_id);
        let fp_hex = ann.fingerprint.to_hex();
        let os_label = format!("{:?}", ann.os);
        let props = [
            ("id", ann.device_id.as_str()),
            ("name", ann.device_name.as_str()),
            ("os", os_label.as_str()),
            ("fp", fp_hex.as_str()),
        ];
        let info = ServiceInfo::new(
            MDNS_SERVICE_TYPE,
            &ann.device_id,
            &host,
            ips,
            ann.quic_port,
            &props[..],
        )
        .map_err(|e| NetError::Discovery(e.to_string()))?;
        let fullname = info.get_fullname().to_string();
        daemon
            .register(info)
            .map_err(|e| NetError::Discovery(e.to_string()))?;
        Ok(Self { daemon, fullname })
    }

    pub fn browse_once(&self) -> Result<Vec<(DiscoveryAnnouncement, SocketAddr)>, NetError> {
        let receiver = self
            .daemon
            .browse(MDNS_SERVICE_TYPE)
            .map_err(|e| NetError::Discovery(e.to_string()))?;
        let mut found = Vec::new();
        while let Ok(event) = receiver.try_recv() {
            if let ServiceEvent::ServiceResolved(info) = event
                && let Some(ip) = info.get_addresses().iter().next()
                && let Some(id) = info.get_property_val_str("id")
                && let Some(name) = info.get_property_val_str("name")
                && let Some(fp_hex) = info.get_property_val_str("fp")
                && let Ok(fp) = CertFingerprint::from_hex(fp_hex)
            {
                let os = match info.get_property_val_str("os") {
                    Some("Windows") => PeerOs::Windows,
                    Some("MacOs") => PeerOs::MacOs,
                    Some("Android") => PeerOs::Android,
                    Some("AndroidTv") => PeerOs::AndroidTv,
                    Some("Ios") => PeerOs::Ios,
                    _ => PeerOs::Linux,
                };
                found.push((
                    DiscoveryAnnouncement {
                        device_id: id.to_string(),
                        device_name: name.to_string(),
                        os,
                        quic_port: info.get_port(),
                        fingerprint: fp,
                    },
                    SocketAddr::new(ip.to_ip_addr(), info.get_port()),
                ));
            }
        }
        Ok(found)
    }
}

impl Drop for MdnsAdvertiser {
    fn drop(&mut self) {
        let _ = self.daemon.unregister(&self.fullname);
        let _ = self.daemon.shutdown();
    }
}

#[must_use]
pub fn filter_routable_lan_ips(candidates: impl IntoIterator<Item = IpAddr>) -> Vec<IpAddr> {
    let mut ips = Vec::new();
    for ip in candidates {
        let is_unscoped_link_local_v6 =
            matches!(ip, IpAddr::V6(v6) if (v6.segments()[0] & 0xffc0) == 0xfe80);
        if !ip.is_loopback()
            && !is_unscoped_link_local_v6
            && crate::net_guard::is_private_or_tailscale_ip(ip)
            && !ips.contains(&ip)
        {
            ips.push(ip);
        }
    }
    ips.sort_by_key(IpAddr::is_ipv6);
    ips
}

#[must_use]
pub fn local_lan_ips() -> Vec<IpAddr> {
    if_addrs::get_if_addrs()
        .map_or_default(|ifaces| filter_routable_lan_ips(ifaces.into_iter().map(|i| i.ip())))
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, SocketAddr, TcpListener};

    use super::{filter_routable_lan_ips, local_lan_ips};

    #[test]
    fn filter_routable_lan_ips_excludes_macos_unscoped_link_local_v6_and_prefers_ipv4() {
        let macos_ifaces: Vec<IpAddr> = [
            "127.0.0.1",
            "::1",
            "fe80::1",
            "fe80::aede:48ff:fe00:1122",
            "fd12:3456:789a::5",
            "192.168.64.2",
            "192.168.64.2",
            "203.0.113.9",
        ]
        .into_iter()
        .map(|s| s.parse().expect("ip"))
        .collect();

        let filtered = filter_routable_lan_ips(macos_ifaces);
        assert_eq!(
            filtered,
            vec![
                "192.168.64.2".parse::<IpAddr>().expect("v4"),
                "fd12:3456:789a::5".parse::<IpAddr>().expect("ula v6"),
            ]
        );

        for ip in local_lan_ips() {
            TcpListener::bind(SocketAddr::new(ip, 0))
                .unwrap_or_else(|e| panic!("local_lan_ips returned unbindable {ip}: {e}"));
        }
    }
}

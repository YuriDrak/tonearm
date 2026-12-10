//! mDNS / DNS-SD advertisement and browsing (PROTOCOL.md §3.1).
//!
//! Results are hints: identity is proven only by the handshake.

use crate::SERVICE_TYPE;
use crate::id::DeviceId;
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use std::net::IpAddr;

pub use mdns_sd::Error as MdnsError;

/// What to advertise.
#[derive(Debug, Clone)]
pub struct AdvertiseInfo {
    pub id: DeviceId,
    pub name: String,
    pub port: u16,
    pub player: bool,
    pub controller: bool,
    /// Hub role (PROTOCOL.md §16.1).
    pub hub: bool,
    pub pairing_open: bool,
}

impl AdvertiseInfo {
    fn roles(&self) -> String {
        format!(
            "{}{}{}",
            if self.player { "p" } else { "" },
            if self.controller { "c" } else { "" },
            if self.hub { "h" } else { "" }
        )
    }

    fn service_info(&self) -> Result<ServiceInfo, MdnsError> {
        let host = format!("tonearm-{}.local.", self.id);
        let versions = crate::SUPPORTED_VERSIONS
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let roles = self.roles();
        let props = [
            ("pv", versions.as_str()),
            ("id", self.id.as_str()),
            ("ro", roles.as_str()),
            ("pw", if self.pairing_open { "1" } else { "0" }),
        ];
        Ok(
            ServiceInfo::new(SERVICE_TYPE, &self.name, &host, "", self.port, &props[..])?
                .enable_addr_auto(),
        )
    }
}

/// A live advertisement. Unregisters when stopped or dropped.
pub struct Advertisement {
    daemon: ServiceDaemon,
    info: AdvertiseInfo,
    fullname: String,
}

pub fn advertise(info: AdvertiseInfo) -> Result<Advertisement, MdnsError> {
    let daemon = ServiceDaemon::new()?;
    let si = info.service_info()?;
    let fullname = si.get_fullname().to_owned();
    daemon.register(si)?;
    Ok(Advertisement {
        daemon,
        info,
        fullname,
    })
}

impl std::fmt::Debug for Advertisement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Advertisement")
            .field("fullname", &self.fullname)
            .finish()
    }
}

impl Advertisement {
    /// Re-announces with an updated pairing flag.
    pub fn set_pairing_open(&mut self, open: bool) -> Result<(), MdnsError> {
        self.info.pairing_open = open;
        self.daemon.register(self.info.service_info()?)
    }

    pub fn stop(self) {
        drop(self);
    }
}

impl Drop for Advertisement {
    fn drop(&mut self) {
        let _ = self.daemon.unregister(&self.fullname);
        let _ = self.daemon.shutdown();
    }
}

/// A resolved device.
#[derive(Debug, Clone, PartialEq)]
pub struct DiscoveredDevice {
    pub fullname: String,
    pub id: Option<DeviceId>,
    pub name: String,
    pub addrs: Vec<IpAddr>,
    pub port: u16,
    pub versions: Vec<u32>,
    pub player: bool,
    pub controller: bool,
    pub hub: bool,
    pub pairing_open: bool,
}

impl DiscoveredDevice {
    /// `host:port` suitable for [`crate::client::Controller::connect`], preferring IPv4.
    pub fn addr(&self) -> Option<String> {
        let ip = self
            .addrs
            .iter()
            .find(|a| a.is_ipv4())
            .or_else(|| self.addrs.first())?;
        Some(match ip {
            IpAddr::V4(v4) => format!("{v4}:{}", self.port),
            IpAddr::V6(v6) => format!("[{v6}]:{}", self.port),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum DiscoveryEvent {
    Found(DiscoveredDevice),
    Lost { fullname: String },
}

/// Browses for players. Stops when dropped.
pub struct Browser {
    daemon: ServiceDaemon,
    rx: mdns_sd::Receiver<ServiceEvent>,
}

pub fn browse() -> Result<Browser, MdnsError> {
    let daemon = ServiceDaemon::new()?;
    let rx = daemon.browse(SERVICE_TYPE)?;
    Ok(Browser { daemon, rx })
}

impl std::fmt::Debug for Browser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Browser")
    }
}

impl Browser {
    /// Next found or lost device; `None` when the daemon stops.
    pub async fn next(&self) -> Option<DiscoveryEvent> {
        loop {
            match self.rx.recv_async().await.ok()? {
                ServiceEvent::ServiceResolved(s) => {
                    let name = s
                        .fullname
                        .strip_suffix(&format!(".{SERVICE_TYPE}"))
                        .unwrap_or(&s.fullname);
                    let flag = |k: &str| s.get_property_val_str(k);
                    let roles = flag("ro").unwrap_or("");
                    return Some(DiscoveryEvent::Found(DiscoveredDevice {
                        fullname: s.fullname.clone(),
                        id: flag("id").and_then(DeviceId::parse),
                        name: mdns_sd::instance_name_unescaped(name),
                        addrs: s.get_addresses().iter().map(|a| a.to_ip_addr()).collect(),
                        port: s.get_port(),
                        versions: flag("pv")
                            .unwrap_or("")
                            .split(',')
                            .filter_map(|v| v.trim().parse().ok())
                            .collect(),
                        player: roles.contains('p'),
                        controller: roles.contains('c'),
                        hub: roles.contains('h'),
                        pairing_open: flag("pw") == Some("1"),
                    }));
                }
                ServiceEvent::ServiceRemoved(_, fullname) => {
                    return Some(DiscoveryEvent::Lost { fullname });
                }
                _ => continue,
            }
        }
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.daemon.stop_browse(SERVICE_TYPE);
        let _ = self.daemon.shutdown();
    }
}

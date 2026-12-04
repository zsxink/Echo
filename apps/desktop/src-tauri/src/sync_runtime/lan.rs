//! LAN address selection shared by the host and peer lifecycle.

use std::net::IpAddr;

use super::SyncRuntimeError;

pub fn selected_lan_address(address: &str) -> Result<IpAddr, SyncRuntimeError> {
    let address: IpAddr = address
        .parse()
        .map_err(|_| SyncRuntimeError::InvalidAddress)?;
    let valid = match address {
        IpAddr::V4(address) => address.is_private() || address.is_link_local(),
        IpAddr::V6(address) => (address.segments()[0] & 0xfe00) == 0xfc00,
    };
    if valid {
        Ok(address)
    } else {
        Err(SyncRuntimeError::InvalidAddress)
    }
}

pub fn available_local_lan_addresses() -> Vec<IpAddr> {
    let Ok(interfaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut addresses = interfaces
        .into_iter()
        .filter(|interface| {
            interface.is_oper_up()
                && !interface.is_loopback()
                && !interface.is_link_local()
                && !interface.is_p2p()
        })
        .map(|interface| interface.ip())
        .filter(|address| match address {
            IpAddr::V4(address) => address.is_private(),
            IpAddr::V6(address) => (address.segments()[0] & 0xfe00) == 0xfc00,
        })
        .collect::<Vec<_>>();
    addresses.sort_by_key(|address| match address {
        IpAddr::V4(address) if address.octets()[0] == 192 && address.octets()[1] == 168 => 0,
        IpAddr::V4(address) if address.octets()[0] == 10 => 1,
        IpAddr::V4(address)
            if address.octets()[0] == 172 && (16..=31).contains(&address.octets()[1]) =>
        {
            2
        }
        IpAddr::V4(_) => 3,
        IpAddr::V6(_) => 4,
    });
    addresses.dedup();
    addresses
}

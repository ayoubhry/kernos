//! Serveur DNS utilisé par l'hôte.

use std::net::SocketAddr;

/// Serveur de la carte qui mène à Internet ou, à défaut, d'une autre carte.
#[cfg(windows)]
pub fn host_server(port: u16) -> Option<SocketAddr> {
    use std::ptr::null;
    use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_FRIENDLY_NAME, GAA_FLAG_SKIP_MULTICAST,
        GAA_FLAG_SKIP_UNICAST, GetAdaptersAddresses, GetBestInterface, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::AF_UNSPEC;

    // Seule la table de routage est consultée : rien n'est envoyé.
    let internet = u32::from_ne_bytes([1, 1, 1, 1]);
    let mut best = 0;
    // SAFETY: `best` est un emplacement valide pour le résultat.
    if unsafe { GetBestInterface(internet, &mut best) } != NO_ERROR {
        best = 0;
    }

    let flags = GAA_FLAG_SKIP_ANYCAST
        | GAA_FLAG_SKIP_FRIENDLY_NAME
        | GAA_FLAG_SKIP_MULTICAST
        | GAA_FLAG_SKIP_UNICAST;
    let mut len: u32 = 16 * 1024;
    // Des `u64` pour respecter l'alignement des structures.
    let mut buffer: Vec<u64>;
    loop {
        buffer = vec![0; (len as usize).div_ceil(8)];
        // SAFETY: `buffer` contient au moins `len` octets inscriptibles.
        let status = unsafe {
            GetAdaptersAddresses(
                AF_UNSPEC.into(),
                flags,
                null(),
                buffer.as_mut_ptr().cast(),
                &mut len,
            )
        };
        match status {
            NO_ERROR => break,
            ERROR_BUFFER_OVERFLOW => {}
            _ => return None,
        }
    }

    let mut servers = Vec::new();
    let mut next = buffer.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
    // SAFETY: les pointeurs de ces listes chaînées sont nuls ou désignent des
    // éléments initialisés par l'appel précédent dans `buffer`, toujours en vie.
    while let Some(adapter) = unsafe { next.as_ref() } {
        next = adapter.Next;
        // SAFETY: les deux variantes de l'union recouvrent des entiers.
        let index = unsafe { adapter.Anonymous1.Anonymous.IfIndex };
        let mut entry = adapter.FirstDnsServerAddress;
        // SAFETY: même liste, voir plus haut.
        while let Some(server) = unsafe { entry.as_ref() } {
            entry = server.Next;
            // SAFETY: Windows fournit une adresse valide de cette longueur.
            let addr = unsafe { socket_addr(&server.Address, port) };
            if let Some(addr) = addr.filter(|_| adapter.OperStatus == IfOperStatusUp) {
                servers.push((index != best, adapter.Ipv4Metric, addr));
            }
        }
    }
    // Le tri stable garde l'ordre des serveurs d'une même carte.
    servers.sort_by_key(|&(other, metric, _)| (other, metric));
    servers.first().map(|&(_, _, addr)| addr)
}

/// # Safety
///
/// `address` doit désigner une adresse valide de la longueur annoncée.
#[cfg(windows)]
unsafe fn socket_addr(
    address: &windows_sys::Win32::Networking::WinSock::SOCKET_ADDRESS,
    port: u16,
) -> Option<SocketAddr> {
    use std::net::{Ipv4Addr, Ipv6Addr, SocketAddrV6};
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6, SOCKADDR_IN, SOCKADDR_IN6};

    let len = address.iSockaddrLength as usize;
    // SAFETY: garanti par l'appelant, comme les lectures suivantes.
    let family = unsafe { address.lpSockaddr.as_ref()?.sa_family };
    if family == AF_INET && len >= size_of::<SOCKADDR_IN>() {
        // SAFETY: voir plus haut ; la famille désigne ce type.
        let v4 = unsafe { address.lpSockaddr.cast::<SOCKADDR_IN>().read_unaligned() };
        // SAFETY: l'union recouvre toujours quatre octets.
        let ip = Ipv4Addr::from(unsafe { v4.sin_addr.S_un.S_addr }.to_ne_bytes());
        Some(SocketAddr::new(ip.into(), port))
    } else if family == AF_INET6 && len >= size_of::<SOCKADDR_IN6>() {
        // SAFETY: voir plus haut ; la famille désigne ce type.
        let v6 = unsafe { address.lpSockaddr.cast::<SOCKADDR_IN6>().read_unaligned() };
        // SAFETY: l'union recouvre toujours seize octets.
        let ip = Ipv6Addr::from(unsafe { v6.sin6_addr.u.Byte });
        // Windows annonce fec0:0:0:ffff::1 à 3 quand aucun DNS n'est configuré.
        let placeholder = ip.segments()[0] & 0xFFC0 == 0xFEC0;
        // SAFETY: l'union recouvre toujours un entier.
        let scope = unsafe { v6.Anonymous.sin6_scope_id };
        (!placeholder).then(|| SocketAddrV6::new(ip, port, 0, scope).into())
    } else {
        None
    }
}

#[cfg(not(windows))]
pub fn host_server(port: u16) -> Option<SocketAddr> {
    let config = std::fs::read_to_string("/etc/resolv.conf").ok()?;
    let ip = config
        .lines()
        .find_map(|line| line.strip_prefix("nameserver ")?.trim().parse().ok())?;
    Some(SocketAddr::new(ip, port))
}

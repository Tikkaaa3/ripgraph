//! Windows retries refused loopback connections. Skip HTTP only when both
//! TCP tables confirm there is no listener. A matching port still needs /health.
use std::mem::{offset_of, size_of};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
};
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};

pub(crate) fn closed(endpoint: &str) -> bool {
    let Ok(url) = url::Url::parse(endpoint) else {
        return false;
    };
    match url.host() {
        Some(url::Host::Ipv4(ip)) if ip.is_loopback() => {}
        Some(url::Host::Ipv6(ip)) if ip.is_loopback() => {}
        Some(url::Host::Domain("localhost")) => {}
        _ => return false,
    }
    let Some(port) = url.port_or_known_default() else {
        return false;
    };
    !listening(AF_INET, port) && !listening(AF_INET6, port)
}

fn listening(family: u16, port: u16) -> bool {
    let (stride, offset) = if family == AF_INET {
        (
            size_of::<MIB_TCPROW_OWNER_PID>(),
            offset_of!(MIB_TCPROW_OWNER_PID, dwLocalPort),
        )
    } else {
        (
            size_of::<MIB_TCP6ROW_OWNER_PID>(),
            offset_of!(MIB_TCP6ROW_OWNER_PID, dwLocalPort),
        )
    };
    let mut bytes = 0u32;
    // SAFETY: the first call queries the required size. Both table formats
    // are a DWORD count followed by DWORD-aligned rows. Never read a partial
    // table, including when a new listener raced the size query.
    unsafe {
        GetExtendedTcpTable(
            std::ptr::null_mut(),
            &mut bytes,
            0,
            family.into(),
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        );
        if bytes < 4 {
            return true;
        }
        let mut words = vec![0u32; (bytes as usize).div_ceil(4)];
        if GetExtendedTcpTable(
            words.as_mut_ptr().cast(),
            &mut bytes,
            0,
            family.into(),
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        ) != 0
        {
            return true;
        }
        let rows = words[1..].chunks_exact(stride / 4);
        let count = words[0] as usize;
        count > rows.len()
            || rows
                .take(count)
                .any(|r| r[offset / 4] as u16 == port.to_be())
    }
}

#[test]
fn live_loopback_listeners_and_remote_hosts_still_use_http() {
    assert!(!closed("https://example.org"));
    for addr in ["127.0.0.1:0", "[::1]:0"] {
        let listener = std::net::TcpListener::bind(addr).unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        assert!(!closed(&endpoint));
        drop(listener);
        assert!(closed(&endpoint));
    }
}

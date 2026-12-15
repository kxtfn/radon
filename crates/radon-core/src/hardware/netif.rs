//! Network adapters: active physical connections, link speed, IPv4 and traffic.
//!
//! The adapter list (`GetIfTable2`) and addresses (`GetAdaptersAddresses`) are refreshed every
//! few samples; on each sample only `GetIfEntry2` is called for the adapters already found.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Instant;

use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_FRIENDLY_NAME,
    GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, GetIfEntry2, GetIfTable2, IP_ADAPTER_ADDRESSES_LH, MIB_IF_ROW2,
    MIB_IF_TABLE2,
};
use windows::Win32::Networking::WinSock::SOCKADDR_IN;

use crate::util::from_wide;

const AF_INET: u32 = 2;
const IF_TYPE_ETHERNET: u32 = 6;
const IF_TYPE_WIFI: u32 = 71;
const IF_TYPE_WWAN: u32 = 243;
const IF_TYPE_WWAN_CDMA: u32 = 244;
const IF_TYPE_LOOPBACK: u32 = 24;
const OPER_UP: i32 = 1;
const MEDIA_CONNECTED: i32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetKind {
    Ethernet,
    WiFi,
    Cellular,
    Other,
}

#[derive(Clone, Debug)]
pub struct NetSample {
    pub luid: u64,
    /// "Wi-Fi", "Ethernet"
    pub name: Arc<str>,
    /// Adapter model
    pub description: Arc<str>,
    pub kind: NetKind,
    /// Link speed, bit/s (the larger of receive and transmit)
    pub link: u64,
    pub ipv4: Option<Arc<str>>,
    /// Bytes/s
    pub send: u64,
    pub recv: u64,
}

struct Adapter {
    row: Box<MIB_IF_ROW2>,
    name: Arc<str>,
    description: Arc<str>,
    kind: NetKind,
    prev: Option<(u64, u64, Instant)>,
}

#[derive(Default)]
pub(crate) struct NetSampler {
    adapters: Vec<Adapter>,
    ipv4: HashMap<u64, Arc<str>>,
    ticks: u32,
}

fn is_active(r: &MIB_IF_ROW2) -> bool {
    let flags = r.InterfaceAndOperStatusFlags._bitfield;
    let hardware = flags & 1 != 0;
    let filter = flags & 2 != 0;
    hardware
        && !filter
        && r.Type != IF_TYPE_LOOPBACK
        && r.OperStatus.0 == OPER_UP
        && r.MediaConnectState.0 == MEDIA_CONNECTED
}

impl NetSampler {
    /// `refresh`: re-read the adapter list once per this many samples.
    pub fn sample(&mut self, refresh: u32) -> Vec<NetSample> {
        if self.ticks.is_multiple_of(refresh.max(1)) {
            self.refresh();
        }
        self.ticks = self.ticks.wrapping_add(1);
        let now = Instant::now();
        let mut out = Vec::new();
        for a in &mut self.adapters {
            if unsafe { GetIfEntry2(&mut *a.row) }.is_err() || !is_active(&a.row) {
                continue;
            }
            let (inb, outb) = (a.row.InOctets, a.row.OutOctets);
            let (mut send, mut recv) = (0, 0);
            if let Some((pi, po, at)) = a.prev {
                let dt = now.duration_since(at).as_secs_f64();
                if dt > 0.05 {
                    recv = (inb.saturating_sub(pi) as f64 / dt) as u64;
                    send = (outb.saturating_sub(po) as f64 / dt) as u64;
                }
            }
            a.prev = Some((inb, outb, now));
            let luid = unsafe { a.row.InterfaceLuid.Value };
            out.push(NetSample {
                luid,
                name: a.name.clone(),
                description: a.description.clone(),
                kind: a.kind,
                link: a.row.ReceiveLinkSpeed.max(a.row.TransmitLinkSpeed),
                ipv4: self.ipv4.get(&luid).cloned(),
                send,
                recv,
            });
        }
        out
    }

    /// Re-read the adapter list and their addresses; previous counters are kept.
    fn refresh(&mut self) {
        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if unsafe { GetIfTable2(&mut table) }.is_err() || table.is_null() {
            return;
        }
        let rows = unsafe { std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize) };
        let mut next = Vec::new();
        for r in rows.iter().filter(|r| is_active(r)) {
            let luid = unsafe { r.InterfaceLuid.Value };
            let old = self
                .adapters
                .iter()
                .position(|a| unsafe { a.row.InterfaceLuid.Value } == luid)
                .map(|i| self.adapters.swap_remove(i));
            next.push(match old {
                Some(a) => a,
                None => Adapter {
                    row: Box::new(*r),
                    name: from_wide(&r.Alias).into(),
                    description: from_wide(&r.Description).into(),
                    kind: match r.Type {
                        IF_TYPE_ETHERNET => NetKind::Ethernet,
                        IF_TYPE_WIFI => NetKind::WiFi,
                        IF_TYPE_WWAN | IF_TYPE_WWAN_CDMA => NetKind::Cellular,
                        _ => NetKind::Other,
                    },
                    prev: None,
                },
            });
        }
        unsafe { FreeMibTable(table.cast()) };
        next.sort_by_key(|a| (a.kind != NetKind::Ethernet, a.kind != NetKind::WiFi, a.name.to_string()));
        self.adapters = next;
        self.ipv4 = ipv4_addresses();
    }
}

/// First IPv4 address of each adapter.
fn ipv4_addresses() -> HashMap<u64, Arc<str>> {
    let mut out = HashMap::new();
    let flags =
        GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER | GAA_FLAG_SKIP_FRIENDLY_NAME;
    let mut size = 16 * 1024u32;
    let mut buf: Vec<u64> = Vec::new();
    for _ in 0..3 {
        buf = vec![0; (size as usize).div_ceil(8)];
        let r = unsafe { GetAdaptersAddresses(AF_INET, flags, None, Some(buf.as_mut_ptr().cast()), &mut size) };
        match r {
            0 => break,
            111 => continue, // ERROR_BUFFER_OVERFLOW: the size has already been updated
            _ => return out,
        }
    }
    let mut p = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    while !p.is_null() {
        let a = unsafe { &*p };
        let mut u = a.FirstUnicastAddress;
        while !u.is_null() {
            let ua = unsafe { &*u };
            let sa = ua.Address.lpSockaddr;
            if !sa.is_null() && unsafe { (*sa).sa_family.0 } as u32 == AF_INET {
                let sin = unsafe { &*(sa as *const SOCKADDR_IN) };
                let ip = Ipv4Addr::from(u32::from_be(unsafe { sin.sin_addr.S_un.S_addr }));
                out.insert(unsafe { a.Luid.Value }, ip.to_string().into());
                break;
            }
            u = ua.Next;
        }
        p = a.Next;
    }
    out
}

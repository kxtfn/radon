//! SMBIOS table via `GetSystemFirmwareTable('RSMB')`: memory modules (type 17),
//! computer (type 1), motherboard (type 2) and BIOS (type 0). No WMI and no administrator rights.

use windows::Win32::System::SystemInformation::{FIRMWARE_TABLE_PROVIDER, GetSystemFirmwareTable};

/// Memory module.
#[derive(Clone, Debug, Default)]
pub struct MemModule {
    /// Slot, for example "DIMM A" or "ChannelA-DIMM0"
    pub slot: String,
    pub bank: String,
    /// Bytes
    pub size: u64,
    /// "DDR4", "LPDDR5"...
    pub kind: String,
    /// Rated speed, MT/s
    pub speed: u32,
    /// Configured speed, MT/s
    pub configured: u32,
    pub manufacturer: String,
    pub part: String,
    /// "SODIMM", "DIMM"...
    pub form: String,
}

#[derive(Clone, Debug, Default)]
pub struct Board {
    pub system_vendor: String,
    pub system_product: String,
    pub board_vendor: String,
    pub board_product: String,
    pub bios_vendor: String,
    pub bios_version: String,
    pub bios_date: String,
}

#[derive(Clone, Debug, Default)]
pub struct Smbios {
    pub modules: Vec<MemModule>,
    /// Total number of memory slots (including empty ones)
    pub slots: usize,
    pub board: Board,
}

pub fn read() -> Smbios {
    let raw = table();
    // RawSMBIOSData: Used20CallingMethod, Major, Minor, DmiRevision, Length (u32), data.
    if raw.len() < 8 {
        return Smbios::default();
    }
    let len = u32::from_le_bytes(raw[4..8].try_into().unwrap()) as usize;
    parse(&raw[8..(8 + len).min(raw.len())])
}

fn table() -> Vec<u8> {
    let rsmb = FIRMWARE_TABLE_PROVIDER(u32::from_be_bytes(*b"RSMB"));
    unsafe {
        let n = GetSystemFirmwareTable(rsmb, 0, None);
        if n == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u8; n as usize];
        let got = GetSystemFirmwareTable(rsmb, 0, Some(&mut buf));
        buf.truncate(got.min(n) as usize);
        buf
    }
}

struct Structure<'a> {
    kind: u8,
    f: &'a [u8],
    strings: Vec<&'a [u8]>,
}

impl Structure<'_> {
    fn byte(&self, o: usize) -> Option<u8> {
        self.f.get(o).copied()
    }
    fn word(&self, o: usize) -> Option<u16> {
        self.f.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]))
    }
    fn dword(&self, o: usize) -> Option<u32> {
        self.f.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
    }
    /// String by index from byte `o` (numbered from 1); vendor placeholders are discarded.
    fn str(&self, o: usize) -> String {
        let Some(i) = self.byte(o).filter(|i| *i > 0) else {
            return String::new();
        };
        let s = self
            .strings
            .get(i as usize - 1)
            .map(|b| String::from_utf8_lossy(b).trim().to_string())
            .unwrap_or_default();
        if is_placeholder(&s) { String::new() } else { s }
    }
}

fn is_placeholder(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    l.is_empty()
        || l.contains("to be filled")
        || l == "default string"
        || l == "not specified"
        || l == "not available"
        || l == "unknown"
        || l == "undefined"
        || l == "none"
        || l == "system product name"
        || l == "system manufacturer"
        || l == "o.e.m."
        || l.chars().all(|c| c == '0' || c == ' ')
}

fn structures(data: &[u8]) -> Vec<Structure<'_>> {
    let mut out = Vec::new();
    let mut off = 0usize;
    while off + 4 <= data.len() {
        let kind = data[off];
        let len = data[off + 1] as usize;
        if len < 4 || off + len > data.len() {
            break;
        }
        let f = &data[off..off + len];
        // Strings follow the formatted part; the set ends with two consecutive zeros.
        let mut p = off + len;
        let mut strings = Vec::new();
        loop {
            let start = p;
            while p < data.len() && data[p] != 0 {
                p += 1;
            }
            if p >= data.len() {
                break;
            }
            if p == start {
                // Empty string: either the end of the set (the second zero) or the set is empty.
                p += 1;
                if strings.is_empty() && p < data.len() && data[p] == 0 {
                    p += 1;
                }
                break;
            }
            strings.push(&data[start..p]);
            p += 1;
        }
        out.push(Structure { kind, f, strings });
        if kind == 127 {
            break;
        }
        off = p;
    }
    out
}

fn parse(data: &[u8]) -> Smbios {
    let mut sm = Smbios::default();
    for s in structures(data) {
        match s.kind {
            0 => {
                sm.board.bios_vendor = s.str(0x04);
                sm.board.bios_version = s.str(0x05);
                sm.board.bios_date = s.str(0x08);
            }
            1 => {
                sm.board.system_vendor = s.str(0x04);
                sm.board.system_product = s.str(0x05);
            }
            2 => {
                sm.board.board_vendor = s.str(0x04);
                sm.board.board_product = s.str(0x05);
            }
            17 => {
                sm.slots += 1;
                if let Some(m) = module(&s) {
                    sm.modules.push(m);
                }
            }
            _ => {}
        }
    }
    sm
}

fn module(s: &Structure) -> Option<MemModule> {
    let size = match s.word(0x0C)? {
        0 | 0xFFFF => return None,
        0x7FFF => s.dword(0x1C)? as u64 * 1024 * 1024,
        v if v & 0x8000 != 0 => (v & 0x7FFF) as u64 * 1024,
        v => v as u64 * 1024 * 1024,
    };
    let mut speed = s.word(0x15).unwrap_or(0) as u32;
    if speed == 0xFFFF {
        speed = s.dword(0x54).unwrap_or(0);
    }
    let mut configured = s.word(0x20).unwrap_or(0) as u32;
    if configured == 0xFFFF {
        configured = s.dword(0x58).unwrap_or(0);
    }
    Some(MemModule {
        slot: s.str(0x10),
        bank: s.str(0x11),
        size,
        kind: mem_type(s.byte(0x12).unwrap_or(0)).to_string(),
        speed,
        configured,
        manufacturer: vendor(&s.str(0x17)),
        part: s.str(0x1A),
        form: form_factor(s.byte(0x0E).unwrap_or(0)).to_string(),
    })
}

fn mem_type(t: u8) -> &'static str {
    match t {
        0x12 => "DDR",
        0x13 => "DDR2",
        0x18 => "DDR3",
        0x1A => "DDR4",
        0x1B => "LPDDR",
        0x1C => "LPDDR2",
        0x1D => "LPDDR3",
        0x1E => "LPDDR4",
        0x22 => "DDR5",
        0x23 => "LPDDR5",
        _ => "",
    }
}

fn form_factor(f: u8) -> &'static str {
    match f {
        0x09 => "DIMM",
        0x0D => "SODIMM",
        0x0B => "Row of chips",
        0x0F => "FB-DIMM",
        0x10 => "Die",
        0x11 => "CAMM",
        _ => "",
    }
}

/// Some BIOSes write a JEDEC code ("80CE", "859B...") instead of the manufacturer.
fn vendor(s: &str) -> String {
    let hex = s.len() >= 4 && s.chars().all(|c| c.is_ascii_hexdigit());
    if !hex {
        return s.to_string();
    }
    let code = s[..4].to_ascii_uppercase();
    let name = match code.as_str() {
        "80CE" | "CE00" => "Samsung",
        "80AD" | "AD00" => "SK hynix",
        "802C" | "2C00" => "Micron",
        "859B" | "9B05" => "Crucial",
        "0198" | "9801" | "8001" => "Kingston",
        "04CB" | "CB04" => "ADATA",
        "029E" | "9E02" => "Corsair",
        "04CD" | "CD04" => "G.Skill",
        "04EF" | "EF04" => "Team Group",
        "8551" | "5185" => "Qimonda",
        "80B3" => "Nanya",
        _ => return s.to_string(),
    };
    name.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_strings_and_modules() {
        // Type 17, length 0x22, strings: "DIMM A", "BANK 0", "80CE000080CE", "M471A1K43DB1".
        let mut f = vec![0u8; 0x22];
        f[0] = 17;
        f[1] = 0x22;
        f[0x0C..0x0E].copy_from_slice(&8192u16.to_le_bytes());
        f[0x0E] = 0x0D;
        f[0x10] = 1;
        f[0x11] = 2;
        f[0x12] = 0x1A;
        f[0x15..0x17].copy_from_slice(&3200u16.to_le_bytes());
        f[0x17] = 3;
        f[0x1A] = 4;
        f[0x20..0x22].copy_from_slice(&2933u16.to_le_bytes());
        let mut data = f;
        for s in ["DIMM A", "BANK 0", "80CE000080CE", "M471A1K43DB1"] {
            data.extend_from_slice(s.as_bytes());
            data.push(0);
        }
        data.push(0);
        // Type 127 is the end of the table, no strings.
        data.extend_from_slice(&[127, 4, 0, 0, 0, 0]);
        let sm = parse(&data);
        assert_eq!(sm.slots, 1);
        let m = &sm.modules[0];
        assert_eq!(m.size, 8 << 30);
        assert_eq!(m.slot, "DIMM A");
        assert_eq!(m.kind, "DDR4");
        assert_eq!(m.form, "SODIMM");
        assert_eq!(m.speed, 3200);
        assert_eq!(m.configured, 2933);
        assert_eq!(m.manufacturer, "Samsung");
        assert_eq!(m.part, "M471A1K43DB1");
    }
}

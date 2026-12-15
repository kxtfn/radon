//! Settings in %APPDATA%\Radon\settings.json.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::i18n::Language;
use crate::procs::Col;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Settings {
    /// Format version: when the default column set changes, old settings are migrated.
    /// Old files have no such field: it reads as 0.
    #[serde(default)]
    pub version: u32,
    pub interval_ms: u64,
    pub tree: bool,
    pub columns: Vec<Col>,
    pub sort: Col,
    pub sort_desc: bool,
    pub theme: Theme,
    pub instrument: bool,
    pub diagnostics: bool,
    /// Apps table: columns, order and widths.
    pub apps: crate::apps_ui::AppsLayout,
    /// Tint process rows by kind: services, Windows, elevated, Store apps, suspended.
    pub kind_colors: bool,
    /// Column widths set by the user
    pub widths: HashMap<Col, f32>,
    /// Resolve host names from IPs (reverse DNS). Radon's only network request.
    pub reverse_dns: bool,
    /// UI language; English by default.
    pub language: Language,
    /// Cards and card parts hidden (or shown) on the System page.
    #[serde(default)]
    pub system: crate::system_ui::Layout,
}

const VERSION: u32 = 4;

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: VERSION,
            interval_ms: 1000,
            tree: false,
            columns: Col::DEFAULT.to_vec(),
            sort: Col::Memory,
            sort_desc: true,
            theme: Theme::System,
            instrument: true,
            apps: Default::default(),
            kind_colors: true,
            diagnostics: false,
            widths: HashMap::new(),
            reverse_dns: true,
            language: Language::English,
            system: Default::default(),
        }
    }
}

fn path() -> io::Result<PathBuf> {
    std::env::var_os("APPDATA")
        .filter(|p| !p.is_empty())
        .map(|a| PathBuf::from(a).join("Radon").join("settings.json"))
        .ok_or_else(|| io::Error::other("APPDATA"))
}

fn normalize(s: &mut Settings) {
    if s.version < 2 {
        s.columns = Col::DEFAULT.to_vec();
    }
    if s.version < 4 {
        s.widths.clear();
    }
    s.version = VERSION;
    let mut seen = std::collections::HashSet::new();
    s.columns.retain(|c| seen.insert(*c));
    if !s.columns.contains(&Col::Name) {
        s.columns.insert(0, Col::Name);
    }
    if !s.columns.contains(&s.sort) {
        s.sort = if s.columns.contains(&Col::Memory) {
            Col::Memory
        } else {
            Col::Name
        };
        s.sort_desc = s.sort.default_desc();
    }
    if !matches!(s.interval_ms, 500 | 1000 | 2000 | 5000) {
        s.interval_ms = 1000;
    }
    s.widths.retain(|_, w| w.is_finite() && *w > 0.);
}

fn read(p: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(p) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

// Never replace a different backup. Re-use an identical one on the next save.
fn backup(p: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    for n in 0u32.. {
        let copy = p.with_extension(format!("corrupt-{n}.json"));
        match fs::File::create_new(&copy) {
            Ok(mut f) => {
                f.write_all(bytes)?;
                f.sync_all()?;
                return Ok(copy);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if fs::read(&copy)? == bytes {
                    return Ok(copy);
                }
            }
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("settings backup"))
}

pub fn load() -> (Settings, Option<String>) {
    match path().and_then(|p| load_at(&p, !crate::shot::Shot::enabled())) {
        Ok(v) => v,
        Err(e) => (Settings::default(), Some(e.to_string())),
    }
}

fn load_at(p: &Path, writable: bool) -> io::Result<(Settings, Option<String>)> {
    let Some(bytes) = read(p)? else {
        return Ok((Settings::default(), None));
    };
    let mut s = match serde_json::from_slice::<Settings>(&bytes) {
        Ok(s) => s,
        Err(e) => {
            let copy = if writable {
                backup(p, &bytes)?.display().to_string()
            } else {
                String::new()
            };
            return Ok((Settings::default(), Some(format!("{e} · {copy}"))));
        }
    };
    let old = s.clone();
    normalize(&mut s);
    let warning = if writable && s != old {
        save_at(p, &s).err().map(|e| e.to_string())
    } else {
        None
    };
    Ok((s, warning))
}

pub fn save(s: &Settings) -> io::Result<()> {
    save_at(&path()?, s)
}

fn save_at(p: &Path, s: &Settings) -> io::Result<()> {
    let json = serde_json::to_vec_pretty(s)?;
    if let Some(b) = read(p)?
        && serde_json::from_slice::<Settings>(&b).is_err()
    {
        backup(p, &b)?;
    }
    atomic_write(p, |f| f.write_all(&json), replace)
}

fn atomic_write(
    p: &Path,
    write: impl FnOnce(&mut fs::File) -> io::Result<()>,
    commit: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    static ID: AtomicU64 = AtomicU64::new(0);
    if let Some(dir) = p.parent() {
        fs::create_dir_all(dir)?;
    }
    let (temp, mut f) = loop {
        let temp = p.with_extension(format!(
            "{}.{}.tmp",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::File::create_new(&temp) {
            Ok(f) => break (temp, f),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let result = write(&mut f).and_then(|_| f.sync_all());
    drop(f);
    let result = result.and_then(|_| commit(&temp, p));
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

fn replace(src: &Path, dst: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW};
    use windows::core::PCWSTR;
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let (a, b) = (wide(src), wide(dst));
    unsafe {
        MoveFileExW(
            PCWSTR(a.as_ptr()),
            PCWSTR(b.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(io::Error::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_survive_failures_and_migration() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!(
            "radon-{}-{}",
            std::process::id(),
            radon_core::util::now_filetime()
        ));
        let p = dir.join("settings.json");
        let s = Settings {
            language: Language::Russian,
            theme: Theme::Dark,
            widths: HashMap::from([(Col::Name, 235.)]),
            ..Default::default()
        };
        save_at(&p, &s)?;
        assert_eq!(load_at(&p, true)?, (s.clone(), None));
        let old = fs::read(&p)?;
        assert!(
            atomic_write(
                &p,
                |f| {
                    f.write_all(b"partial")?;
                    Err(io::ErrorKind::PermissionDenied.into())
                },
                replace
            )
            .is_err()
        );
        assert_eq!(fs::read(&p)?, old);
        assert!(atomic_write(&p, |f| f.write_all(b"{}"), |_, _| Err(io::Error::other("interrupted"))).is_err());
        assert_eq!(fs::read(&p)?, old);
        assert_eq!(fs::read_dir(&dir)?.count(), 1);
        let broken = b"{invalid";
        fs::write(&p, broken)?;
        assert!(load_at(&p, true)?.1.is_some());
        save_at(&p, &s)?;
        let backup = p.with_extension("corrupt-0.json");
        assert_eq!(fs::read(&backup)?, broken);
        fs::write(&p, br#"{"version":3,"columns":["Pid","Pid"],"sort":"Cpu"}"#)?;
        let (migrated, err) = load_at(&p, true)?;
        assert!(err.is_none());
        assert_eq!(migrated.columns, vec![Col::Name, Col::Pid]);
        assert_eq!(migrated.sort, Col::Name);
        assert_eq!(serde_json::from_slice::<Settings>(&fs::read(&p)?)?, migrated);
        fs::remove_file(backup)?;
        fs::remove_file(p)?;
        fs::remove_dir(dir)
    }
}

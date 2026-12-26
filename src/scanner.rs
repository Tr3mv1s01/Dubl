use crate::{
    Control, Entry, Settings,
    duplicates::{checkpoint, issue},
    security,
};
use anyhow::{Result, bail};
use rayon::prelude::*;
use rusqlite::{Connection, params};
use std::{
    collections::HashSet,
    ffi::OsString,
    fs::{self, OpenOptions},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    Storage::FileSystem::*,
    System::{IO::DeviceIoControl, Ioctl::*},
};

pub fn drives() -> Vec<PathBuf> {
    // SAFETY: no parameters; the return value is a drive-letter bit mask.
    let mask = unsafe { GetLogicalDrives() };
    ('A'..='Z')
        .enumerate()
        .filter_map(|(i, l)| {
            let p = PathBuf::from(format!("{l}:\\"));
            (mask & (1 << i) != 0 && local(&p)).then_some(p)
        })
        .collect()
}
fn local(p: &Path) -> bool {
    let wide: Vec<_> = p.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: wide is NUL terminated and valid during the call. Removable, fixed or RAM.
    matches!(unsafe { GetDriveTypeW(wide.as_ptr()) }, 2 | 3 | 6)
}
fn capacity(letter: char) -> usize {
    // Query a volume without requesting data access or elevation.
    let Ok(f) = OpenOptions::new()
        .access_mode(0)
        .open(format!(r"\\.\{letter}:"))
    else {
        return 1;
    };
    let property = |id| {
        let q = STORAGE_PROPERTY_QUERY {
            PropertyId: id,
            ..Default::default()
        };
        let mut buf = [0u8; 1024];
        let mut n = 0;
        // SAFETY: live handle, sized input, writable bounded output, synchronous IOCTL.
        let ok = unsafe {
            DeviceIoControl(
                f.as_raw_handle(),
                IOCTL_STORAGE_QUERY_PROPERTY,
                (&raw const q).cast(),
                size_of_val(&q) as u32,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &mut n,
                std::ptr::null_mut(),
            )
        };
        (ok != 0 && n as usize <= buf.len()).then_some((buf, n as usize))
    };
    if let Some((b, n)) = property(StorageDeviceProperty) {
        let i = std::mem::offset_of!(STORAGE_DEVICE_DESCRIPTOR, BusType);
        if n >= i + 4 && b[i..i + 4] == BusTypeNvme.to_le_bytes() {
            return 12;
        }
    }
    if let Some((b, n)) = property(StorageDeviceSeekPenaltyProperty) {
        let i = std::mem::offset_of!(DEVICE_SEEK_PENALTY_DESCRIPTOR, IncursSeekPenalty);
        if n > i && b[i] == 0 {
            return 4;
        }
    }
    1
}
pub fn workers(s: &Settings) -> usize {
    let cpu = std::thread::available_parallelism().map_or(2, usize::from);
    let disks: HashSet<_> = s
        .roots
        .iter()
        .filter_map(|p| p.to_str()?.chars().next().filter(char::is_ascii_alphabetic))
        .map(|l| l.to_ascii_uppercase())
        .collect();
    let limit = disks.into_iter().map(capacity).min().unwrap_or(1);
    match s.mode {
        0 => 1,
        1 => limit.min(cpu.div_ceil(2)).min(6),
        _ => limit.min(cpu),
    }
}
pub fn encode(p: &Path) -> Vec<u8> {
    p.as_os_str()
        .encode_wide()
        .flat_map(u16::to_le_bytes)
        .collect()
}
pub fn decode(bytes: Vec<u8>) -> PathBuf {
    OsString::from_wide(
        &bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect::<Vec<_>>(),
    )
    .into()
}
fn key(p: &Path) -> String {
    p.to_string_lossy().trim_end_matches('\\').to_lowercase()
}
struct Filter<'a> {
    s: &'a Settings,
    dirs: HashSet<String>,
    ext: HashSet<String>,
}
enum Item {
    Dir(PathBuf),
    File(Entry),
}
impl Filter<'_> {
    fn walk(&self, p: &Path, c: &Control, tx: &crossbeam_channel::Sender<Item>) -> Result<()> {
        if fs::symlink_metadata(p)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            bail!("Точка повторной обработки")
        }
        for ent in fs::read_dir(p)? {
            checkpoint(c)?;
            let ent = match ent {
                Ok(e) => e,
                Err(e) => {
                    issue(c, p, e);
                    continue;
                }
            };
            let path = ent.path();
            let m = match ent.metadata() {
                Ok(m) => m,
                Err(e) => {
                    issue(c, &path, e);
                    continue;
                }
            };
            if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                issue(c, &path, "Пропущена точка повторной обработки");
                continue;
            }
            let item = if m.is_dir() {
                if self.dirs.contains(&key(&path)) {
                    continue;
                }
                Item::Dir(path)
            } else {
                if !m.is_file()
                    || m.len() < self.s.min
                    || m.len() > self.s.max
                    || path
                        .extension()
                        .is_some_and(|x| self.ext.contains(&x.to_string_lossy().to_lowercase()))
                {
                    continue;
                }
                match security::snapshot(&path) {
                    Ok(e) if e.size == m.len() => Item::File(e),
                    Ok(_) => {
                        issue(c, &path, "Изменён при обходе");
                        continue;
                    }
                    Err(e) => {
                        issue(c, &path, e);
                        continue;
                    }
                }
            };
            if tx.send(item).is_err() {
                break;
            }
        }
        Ok(())
    }
}
pub fn enumerate(
    db: &Connection,
    s: &Settings,
    c: &Control,
    pool: &rayon::ThreadPool,
) -> Result<()> {
    let own = crate::data();
    let filter = Filter {
        s,
        dirs: s
            .excluded
            .iter()
            .chain([&own])
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| key(p))
            .collect(),
        ext: s
            .extensions
            .iter()
            .map(|x| {
                x.trim()
                    .trim_start_matches("*.")
                    .trim_start_matches('.')
                    .to_lowercase()
            })
            .collect(),
    };
    db.execute_batch("CREATE TEMP TABLE dirs(path BLOB);CREATE TEMP TABLE items(id TEXT UNIQUE,path BLOB,size INTEGER,born INTEGER,mtime INTEGER,protected INTEGER,partial BLOB,changed INTEGER,digest BLOB);")?;
    let mut add_dir = db.prepare("INSERT INTO dirs VALUES(?)")?;
    let mut add_file=db.prepare("INSERT INTO items(id,path,size,born,mtime,protected) VALUES(?,?,?,?,?,?) ON CONFLICT(id) DO NOTHING")?;
    let mut roots = HashSet::new();
    'root: for p in &s.roots {
        let text = p.to_string_lossy();
        if !p.is_absolute()
            || text.as_bytes().get(1) != Some(&b':')
            || !local(Path::new(text.get(..3).unwrap_or("")))
        {
            issue(c, p, "Нужен локальный путь с буквой диска");
            continue;
        }
        if p.ancestors().any(|a| filter.dirs.contains(&key(a))) {
            continue;
        }
        // Check from drive down so a junction cannot redirect a selected subfolder to a share.
        for ancestor in p.ancestors().collect::<Vec<_>>().into_iter().rev() {
            match fs::symlink_metadata(ancestor) {
                Ok(m) if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 => (),
                Ok(_) => {
                    issue(c, ancestor, "Точка повторной обработки в пути");
                    continue 'root;
                }
                Err(e) => {
                    issue(c, ancestor, e);
                    continue 'root;
                }
            }
        }
        if roots.insert(key(p)) {
            add_dir.execute([encode(p)])?;
        }
    }
    let mut pending = db.prepare("SELECT rowid,path FROM dirs ORDER BY rowid LIMIT 256")?;
    loop {
        checkpoint(c)?;
        let dirs: Vec<_> = pending
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, decode(r.get(1)?))))?
            .collect::<rusqlite::Result<_>>()?;
        let Some((last, _)) = dirs.last() else { break };
        db.execute("DELETE FROM dirs WHERE rowid<=?", [last])?;
        // Directory frontier stays on disk. A dedicated consumer keeps SQLite off the worker pool.
        std::thread::scope(|scope| -> Result<()> {
            let (tx, rx) = crossbeam_channel::bounded(1024);
            let filter = &filter;
            scope.spawn(move || {
                pool.install(|| {
                    dirs.par_iter().for_each(|(_, p)| {
                        if let Err(e) = filter.walk(p, c, &tx) {
                            issue(c, p, e)
                        }
                    })
                })
            });
            for item in rx {
                checkpoint(c)?;
                match item {
                    Item::Dir(p) => {
                        add_dir.execute([encode(&p)])?;
                    }
                    Item::File(e) => {
                        if add_file.execute(params![
                            e.id,
                            encode(&e.path),
                            e.size,
                            e.created as i64,
                            e.modified as i64,
                            e.protected
                        ])? != 0
                        {
                            c.progress.lock().unwrap().found += 1;
                        }
                    }
                }
            }
            Ok(())
        })?;
    }
    Ok(())
}

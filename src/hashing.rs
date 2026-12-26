use crate::{Control, Entry, duplicates::checkpoint, security};
use anyhow::{Result, ensure};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
};
use windows_sys::Win32::Storage::FileSystem::*;

pub type Digest = [u8; 32];

fn open(e: &Entry) -> Result<(File, i64)> {
    let f = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_SEQUENTIAL_SCAN)
        .open(&e.path)?;
    let actual = security::from_file(&f, &e.path)?;
    ensure!(
        e.id == actual.id
            && e.size == actual.size
            && e.modified == actual.modified
            && e.created == actual.created,
        "Файл изменился после обхода"
    );
    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: File owns the handle, info is writable and sized for FileBasicInfo.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            f.as_raw_handle(),
            FileBasicInfo,
            (&raw mut info).cast(),
            size_of_val(&info) as u32,
        )
    };
    Ok((f, if ok != 0 { info.ChangeTime } else { 0 }))
}
fn read(f: &mut File, b: &mut [u8], c: &Control) -> Result<()> {
    checkpoint(c)?;
    f.read_exact(b)?;
    c.progress.lock().unwrap().bytes += b.len() as u64;
    Ok(())
}
pub fn partial(e: &Entry, c: &Control) -> Result<(Digest, i64)> {
    let (mut f, stamp) = open(e)?;
    let mut b = [0; 8192];
    let n = e.size.min(8192) as usize;
    let first = n.min(4096);
    read(&mut f, &mut b[..first], c)?;
    if n > first {
        f.seek(SeekFrom::Start(e.size - (n - first) as u64))?;
        read(&mut f, &mut b[first..n], c)?;
    }
    Ok((*blake3::hash(&b[..n]).as_bytes(), stamp))
}
pub(super) fn validated(e: &Entry, stamp: i64) -> Result<File> {
    let (f, now) = open(e)?;
    ensure!(stamp == now, "Изменено во время проверки");
    Ok(f)
}
pub fn full(e: &Entry, stamp: i64, hit: Option<Digest>, c: &Control) -> Result<Digest> {
    let mut f = validated(e, stamp)?;
    if let Some(hash) = hit {
        return Ok(hash);
    }
    let mut h = blake3::Hasher::new();
    let mut left = e.size;
    let mut b = vec![0; left.min(512 * 1024) as usize];
    while left != 0 {
        let n = left.min(b.len() as u64) as usize;
        read(&mut f, &mut b[..n], c)?;
        h.update(&b[..n]);
        left -= n as u64;
    }
    Ok(*h.finalize().as_bytes())
}
pub fn equal(a: (&Entry, i64), b: (&Entry, i64), c: &Control) -> Result<bool> {
    let mut x = validated(a.0, a.1)?;
    let mut y = validated(b.0, b.1)?;
    let mut left = a.0.size;
    ensure!(left == b.0.size && a.0.id != b.0.id, "Неверная пара");
    let mut xb = vec![0; left.min(256 * 1024) as usize];
    let mut yb = vec![0; xb.len()];
    while left != 0 {
        let n = left.min(xb.len() as u64) as usize;
        read(&mut x, &mut xb[..n], c)?;
        read(&mut y, &mut yb[..n], c)?;
        if xb[..n] != yb[..n] {
            return Ok(false);
        }
        left -= n as u64;
    }
    Ok(true)
}

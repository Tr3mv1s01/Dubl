//! Только метаданные при обходе. Перед изменениями дополнительно сверяем
//! реальный путь открытого объекта и блокируем запись через режим sharing.
use crate::Entry;
use anyhow::{Result, ensure};
use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io,
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::*;

pub(crate) fn protected_path(path: &Path) -> bool {
    let Some(name) = path.to_str() else {
        return true;
    };
    let name = name.to_ascii_lowercase();
    let raw = name.strip_prefix(r"\\?\").unwrap_or(&name);
    if raw.as_bytes().get(1) != Some(&b':')
        || !raw.as_bytes()[0].is_ascii_alphabetic()
        || !matches!(raw.as_bytes().get(2), Some(b'\\' | b'/'))
        || raw[2..].contains(':')
    {
        return true;
    }
    // Учитываем перенесённые системные каталоги. Значения окружения могут
    // только расширить встроенный список, а не отменить защиту.
    static ROOTS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    let roots = ROOTS.get_or_init(|| {
        [
            "SystemRoot",
            "windir",
            "ProgramFiles",
            "ProgramFiles(x86)",
            "ProgramW6432",
            "ProgramData",
            "LOCALAPPDATA",
            "APPDATA",
        ]
        .iter()
        .filter_map(|key| std::env::var(key).ok())
        .map(|s| format!("{}\\", s.trim_end_matches('\\').to_ascii_lowercase()))
        .collect()
    });
    if roots.iter().any(|r| raw.starts_with(r)) {
        return true;
    }
    if raw[3..].split(['\\', '/']).any(|s| {
        s.ends_with(['.', ' '])
            || matches!(
                s,
                "windows"
                    | "windows.old"
                    | "winnt"
                    | "program files"
                    | "program files (x86)"
                    | "programdata"
                    | "appdata"
                    | "system volume information"
                    | "recovery"
                    | "boot"
                    | "efi"
                    | "config.msi"
                    | "windowsapps"
                    | "dubldata"
                    | "msocache"
                    | "perflogs"
                    | "documents and settings"
                    | "default user"
                    | "steamapps"
                    | "node_modules"
                    | ".git"
                    | ".ssh"
                    | ".gnupg"
                    | "system32"
                    | "syswow64"
                    | "bootmgr"
                    | "ntldr"
                    | "wsl"
                    | "bcd"
                    | "desktop.ini"
                    | "autorun.inf"
            )
            || s.starts_with('$')
    }) {
        return true;
    }
    matches!(
        raw.rsplit('.').next().unwrap_or_default(),
        "exe"
            | "dll"
            | "sys"
            | "com"
            | "ocx"
            | "scr"
            | "cpl"
            | "drv"
            | "mui"
            | "msi"
            | "msix"
            | "appx"
            | "pdb"
            | "inf"
            | "cat"
            | "lnk"
            | "url"
            | "bat"
            | "cmd"
            | "ps1"
            | "vbs"
            | "reg"
            | "manifest"
            | "config"
            | "ini"
            | "db"
            | "db3"
            | "sqlite"
            | "sqlite3"
            | "dat"
            | "vhd"
            | "vhdx"
            | "efi"
            | "pem"
            | "key"
            | "pfx"
            | "kdbx"
            | "pst"
            | "ost"
            | "jar"
            | "pak"
            | "asar"
            | "sav"
    )
}

pub fn snapshot(path: &Path) -> Result<Entry> {
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    from_file(&file, path)
}

pub fn from_file(file: &File, path: &Path) -> Result<Entry> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: File владеет дескриптором на всё время вызова, info доступен для записи.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    let flags = info.dwFileAttributes;
    ensure!(
        flags & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_OFFLINE)
            == 0,
        "Каталог, точка повторной обработки или автономный файл"
    );
    let join = |hi: u32, lo: u32| ((hi as u64) << 32) | lo as u64;
    let index = join(info.nFileIndexHigh, info.nFileIndexLow);
    ensure!(index != 0, "Нет надёжного идентификатора на этом томе");
    Ok(Entry {
        path: path.into(),
        size: join(info.nFileSizeHigh, info.nFileSizeLow),
        created: join(
            info.ftCreationTime.dwHighDateTime,
            info.ftCreationTime.dwLowDateTime,
        ),
        modified: join(
            info.ftLastWriteTime.dwHighDateTime,
            info.ftLastWriteTime.dwLowDateTime,
        ),
        id: format!("{:08x}:{index:016x}", info.dwVolumeSerialNumber),
        protected: info.nNumberOfLinks != 1
            || flags
                & (FILE_ATTRIBUTE_SYSTEM
                    | FILE_ATTRIBUTE_READONLY
                    | FILE_ATTRIBUTE_HIDDEN
                    | FILE_ATTRIBUTE_ENCRYPTED)
                != 0
            || protected_path(path),
    })
}

pub(crate) fn final_path(file: &File) -> Result<PathBuf> {
    let mut buf = vec![0u16; 32768];
    // SAFETY: Размер передаём в UTF-16 кодовых единицах, проверяем переполнение.
    let len = unsafe {
        GetFinalPathNameByHandleW(file.as_raw_handle(), buf.as_mut_ptr(), buf.len() as u32, 0)
    } as usize;
    if len == 0 {
        return Err(io::Error::last_os_error().into());
    }
    ensure!(len < buf.len(), "Слишком длинный путь");
    Ok(OsString::from_wide(&buf[..len]).into())
}

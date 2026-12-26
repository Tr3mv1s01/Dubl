//! Проверяем весь выбор до начала обработки. После этого обрабатываем по
//! одному файлу и явно сообщаем о частичном успехе при сбое.
use crate::{Action, Entry, Group, logging::log, security::*};
use anyhow::{Context, Result, ensure};
use std::{
    collections::HashSet,
    fs::{File, OpenOptions},
    io::{self, Read, Seek},
    mem::{offset_of, size_of},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::*;

pub fn apply(groups: &[Group], selected: &HashSet<PathBuf>, action: Action) -> Result<usize> {
    let result = run(groups, selected, &action);
    if let Err(e) = &result {
        log(&format!("Отказ {action:?} — {e:#}"));
    }
    result
}

fn run(groups: &[Group], selected: &HashSet<PathBuf>, action: &Action) -> Result<usize> {
    ensure!(!selected.is_empty(), "Нет выбранных файлов");
    let mut ids = HashSet::new();
    for g in groups {
        let mut count = 0;
        for f in &g.files {
            if selected.contains(&f.path) {
                ensure!(
                    !f.protected && !protected_path(&f.path),
                    "Защищено: {}",
                    f.path.display()
                );
                ensure!(ids.insert(&f.id), "Повтор идентификатора в выборе");
                count += 1;
            }
        }
        ensure!(
            count == 0 || count < g.files.len(),
            "Оставьте хотя бы один экземпляр каждой группы"
        );
    }
    ensure!(
        ids.len() == selected.len(),
        "Результаты устарели, повторите поиск"
    );
    let mut done = 0;
    for g in groups {
        let mut chosen = g
            .files
            .iter()
            .filter(|e| selected.contains(&e.path))
            .peekable();
        if chosen.peek().is_none() {
            continue;
        }
        let keep = g
            .files
            .iter()
            .find(|f| !ids.contains(&f.id))
            .context("Нет независимой сохраняемой копии")?;
        // Держим исходный экземпляр открытым без FILE_SHARE_WRITE/DELETE до конца группы.
        let mut keeper = open_checked(keep, 0, FILE_SHARE_READ).with_context(|| {
            format!(
                "Выполнено {done}. Не удалось закрепить {}",
                keep.path.display()
            )
        })?;
        for entry in chosen {
            let path = entry.path.display();
            log(&format!("Начато {action:?} — {path}"));
            process(entry, keep, &mut keeper, action).with_context(|| {
                format!("Выполнено {done} из {}. Ошибка: {path}", selected.len())
            })?;
            done += 1;
            log(&format!("Выполнено {action:?} — {path}"));
        }
    }
    Ok(done)
}

fn open_checked(entry: &Entry, access: u32, share: u32) -> Result<File> {
    let file = OpenOptions::new()
        .access_mode(FILE_GENERIC_READ | access)
        .share_mode(share)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_SEQUENTIAL_SCAN)
        .open(&entry.path)?;
    check(&file, entry)?;
    Ok(file)
}

fn check(file: &File, entry: &Entry) -> Result<()> {
    ensure!(
        from_file(file, &entry.path)? == *entry,
        "Изменились атрибуты, дата или идентификатор файла"
    );
    Ok(())
}

fn equal(a: &mut File, b: &mut File, size: u64) -> Result<()> {
    a.rewind()?;
    b.rewind()?;
    let mut left = size;
    let mut x = vec![0; 256 * 1024];
    let mut y = vec![0; x.len()];
    while left > 0 {
        let n = left.min(x.len() as u64) as usize;
        a.read_exact(&mut x[..n])?;
        b.read_exact(&mut y[..n])?;
        ensure!(x[..n] == y[..n], "Содержимое больше не совпадает");
        left -= n as u64;
    }
    ensure!(
        a.read(&mut x[..1])? == 0 && b.read(&mut y[..1])? == 0,
        "Размер изменился"
    );
    Ok(())
}

fn process(entry: &Entry, keep: &Entry, keeper: &mut File, action: &Action) -> Result<()> {
    ensure!(
        entry.size == keep.size && entry.id != keep.id,
        "Неверная группа"
    );
    let (access, share) = match action {
        Action::Trash => (0, FILE_SHARE_READ | FILE_SHARE_DELETE),
        _ => (DELETE, FILE_SHARE_READ),
    };
    let mut src = open_checked(entry, access, share)?;
    equal(&mut src, keeper, entry.size)?;
    check(keeper, keep)?;
    check(&src, entry)?;
    let real = final_path(&src)?;
    ensure!(!protected_path(&real), "Системный или служебный путь");
    single_stream(&src)?;
    match action {
        Action::Delete => dispose(&src),
        Action::Move(dir) => move_file(&mut src, entry, dir),
        Action::Trash => recycle(&real, entry),
    }
}

fn single_stream(src: &File) -> Result<()> {
    let mut buf = [0u64; 256];
    // SAFETY: буфер выровнен по u64, вмещает заголовок FILE_STREAM_INFO.
    // При нескольких потоках (например, NTFS ADS) запрещаем операцию.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            src.as_raw_handle(),
            FileStreamInfo,
            buf.as_mut_ptr().cast(),
            std::mem::size_of_val(&buf) as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error()).context("Невозможно проверить потоки данных");
    }
    ensure!(
        buf[0] as u32 == 0,
        "Дополнительные потоки данных, операция запрещена"
    );
    Ok(())
}

fn dispose(file: &File) -> Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: передаём полностью инициализированную структуру с точным размером.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&raw const info).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

fn rename(file: &File, to: &Path) -> io::Result<()> {
    let wide: Vec<u16> = to.as_os_str().encode_wide().collect();
    if wide.len() >= 32767 || wide.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let bytes = wide.len() * 2;
    let len = size_of::<FILE_RENAME_INFO>() + bytes;
    // SAFETY: нулевой заголовок оставляет ReplaceIfExists=false.
    // u64 обеспечивает выравнивание на Windows x64, место под имя выделено сверх заголовка.
    let mut buf = vec![0u64; len.div_ceil(8)];
    let base = buf.as_mut_ptr();
    let ok = unsafe {
        (*base.cast::<FILE_RENAME_INFO>()).FileNameLength = bytes as u32;
        let dst = base
            .cast::<u8>()
            .add(offset_of!(FILE_RENAME_INFO, FileName))
            .cast::<u16>();
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileRenameInfo,
            base.cast(),
            len as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn move_file(src: &mut File, entry: &Entry, dir: &Path) -> Result<()> {
    use std::os::windows::fs::MetadataExt;
    ensure!(!protected_path(dir), "Папка назначения защищена");
    let directory = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(dir)?;
    let attrs = directory.metadata()?;
    ensure!(
        attrs.is_dir() && attrs.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        "Требуется обычная папка"
    );
    let to = final_path(&directory)?.join(entry.path.file_name().context("Нет имени файла")?);
    ensure!(!protected_path(&to), "Папка назначения защищена");
    match rename(src, &to) {
        Ok(()) => return Ok(()),
        Err(e)
            if e.raw_os_error()
                != Some(windows_sys::Win32::Foundation::ERROR_NOT_SAME_DEVICE as i32) =>
        {
            return Err(e.into());
        }
        _ => {}
    }
    // Между томами — только создание нового файла. При любой ошибке исходник остаётся.
    let mut out = OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .share_mode(0)
        .open(&to)?;
    log(&format!("Создана копия для проверки: {}", to.display()));
    ensure!(final_path(&out)? == to, "Изменилась папка назначения");
    src.rewind()?;
    ensure!(io::copy(src, &mut out)? == entry.size, "Ошибка копирования");
    out.set_modified(src.metadata()?.modified()?)?;
    out.sync_all()?;
    equal(src, &mut out, entry.size)?;
    check(src, entry)?;
    ensure!(!protected_path(&final_path(src)?), "Путь стал защищённым");
    single_stream(src)?;
    dispose(src)
}

fn recycle(real: &Path, entry: &Entry) -> Result<()> {
    use windows::{
        Win32::{System::Com::*, UI::Shell::*},
        core::PCWSTR,
    };
    let text = real.to_str().context("Путь не представим в Shell")?;
    let normal = text.strip_prefix(r"\\?\").unwrap_or(text);
    let path: Vec<_> = normal.encode_utf16().chain([0]).collect();
    ensure!(path.len() <= 260, "Длинный путь не поддержан Корзиной");
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: в том же потоке после успешного CoInitializeEx.
            unsafe { CoUninitialize() }
        }
    }
    // SAFETY: STA и объекты Shell живут только в этом потоке, path завершается нулём.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _apartment = Apartment;
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
        op.SetOperationFlags(
            FOFX_RECYCLEONDELETE
                | FOF_ALLOWUNDO
                | FOF_WANTNUKEWARNING
                | FOF_NO_CONNECTED_ELEMENTS
                | FOF_SILENT
                | FOF_NOERRORUI
                | FOFX_EARLYFAILURE,
        )?;
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None)?;
        op.DeleteItem(&item, None)?;
        // Shell работает с путём, поэтому повторно проверяем его непосредственно перед вызовом.
        ensure!(
            snapshot(Path::new(normal))?.id == entry.id,
            "Подмена пути перед отправкой в Корзину"
        );
        op.PerformOperations()?;
        ensure!(
            !op.GetAnyOperationsAborted()?.as_bool() && !real.try_exists()?,
            "Корзина недоступна или операция отменена"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture() -> Result<(tempfile::TempDir, Vec<Group>, PathBuf, PathBuf)> {
        let d = tempfile::tempdir_in(std::env::current_dir()?)?;
        let a = d.path().join("кот #1.txt");
        let b = d.path().join("копия 🌳.bin");
        fs::write(&a, b"same")?;
        fs::write(&b, b"same")?;
        let g = Group {
            files: vec![snapshot(&a)?, snapshot(&b)?],
        };
        Ok((d, vec![g], a, b))
    }
    #[test]
    fn refuses_all_and_stale_selection() -> Result<()> {
        let (_d, g, a, b) = fixture()?;
        assert!(apply(&g, &HashSet::from([a.clone(), b.clone()]), Action::Delete).is_err());
        assert!(
            apply(
                &g,
                &HashSet::from([a.clone(), b.join("other")]),
                Action::Delete
            )
            .is_err()
        );
        assert!(a.exists() && b.exists());
        Ok(())
    }
    #[test]
    fn changed_even_when_timestamp_restored() -> Result<()> {
        let (_d, g, a, b) = fixture()?;
        let date = b.metadata()?.modified()?;
        fs::write(&b, b"else")?;
        File::options().write(true).open(&b)?.set_modified(date)?;
        assert!(apply(&g, &HashSet::from([b.clone()]), Action::Delete).is_err());
        assert_eq!(fs::read(b)?, b"else");
        assert!(a.exists());
        Ok(())
    }
    #[test]
    fn disappears_or_locked() -> Result<()> {
        let (_d, g, a, b) = fixture()?;
        let selected = HashSet::from([b.clone()]);
        let lock = File::options().read(true).share_mode(0).open(&a)?;
        assert!(apply(&g, &selected, Action::Delete).is_err());
        drop(lock);
        fs::remove_file(a)?;
        assert!(apply(&g, &selected, Action::Delete).is_err());
        assert!(b.exists());
        Ok(())
    }
    #[test]
    fn only_removes_duplicate() -> Result<()> {
        let (_d, g, a, b) = fixture()?;
        assert_eq!(apply(&g, &HashSet::from([b.clone()]), Action::Delete)?, 1);
        assert!(a.exists() && !b.exists());
        Ok(())
    }
    #[test]
    fn never_overwrites() -> Result<()> {
        let (d, g, a, b) = fixture()?;
        let selected = HashSet::from([b.clone()]);
        let dir = d.path().join("архив");
        fs::create_dir(&dir)?;
        let dest = dir.join(b.file_name().unwrap());
        fs::write(&dest, b"keep")?;
        assert!(apply(&g, &selected, Action::Move(dir.clone())).is_err());
        assert!(b.exists());
        assert_eq!(fs::read(&dest)?, b"keep");
        fs::remove_file(&dest)?;
        assert_eq!(apply(&g, &selected, Action::Move(dir))?, 1);
        assert!(a.exists() && !b.exists());
        assert_eq!(fs::read(dest)?, b"same");
        Ok(())
    }
    #[test]
    fn refuses_alternate_streams() -> Result<()> {
        let (_d, g, a, b) = fixture()?;
        let mut ads = b.as_os_str().to_os_string();
        ads.push(":extra");
        fs::write(&ads, b"metadata")?;
        let mut g = g;
        g[0].files[1] = snapshot(&b)?;
        assert!(apply(&g, &HashSet::from([b.clone()]), Action::Delete).is_err());
        assert_eq!(fs::read(ads)?, b"metadata");
        assert!(a.exists() && b.exists());
        Ok(())
    }
    #[test]
    fn protected_and_hardlinks() -> Result<()> {
        for p in [
            r"C:\Windows\System32\x.txt",
            r"\\?\D:\Program Files (x86)\suite\text",
            r"E:\ProgramData\x",
            r"C:\Users\x\AppData\Roaming\settings",
            r"C:\other\service.dll",
        ] {
            assert!(protected_path(Path::new(p)));
        }
        let (d, g, a, b) = fixture()?;
        fs::hard_link(&b, d.path().join("link"))?;
        let entry = snapshot(&b)?;
        assert!(entry.protected);
        assert_eq!(entry.id, snapshot(&d.path().join("link"))?.id);
        assert!(apply(&g, &HashSet::from([b.clone()]), Action::Delete).is_err());
        assert!(b.exists() && a.exists());
        Ok(())
    }
}
